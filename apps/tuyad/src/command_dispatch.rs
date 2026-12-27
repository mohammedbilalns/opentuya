//! Shared channel and group dispatch, ordered per device through durable completion.

use crate::backend::RealDaemon;
use crate::command_request::{CommandRequest, Reservation, ReservedCommand, reserve};
use crate::dp_write::{
    self, CommandError, DeviceEndpoint, DeviceTargets, WriteAccess, internal_error,
};
use crate::lan;
use rusqlite::Connection;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tuya_domain::ChannelId;
use tuya_ipc::ErrorCode;
#[path = "command_completion.rs"]
mod completion;
use completion::{ChannelCompletion, DeviceCompletion, persist_device};

const MAX_PARALLEL_DEVICES: usize = 8;
const ADMISSION_WINDOW: Duration = Duration::from_secs(1);
const COMMAND_BUDGET: Duration = Duration::from_secs(14);

impl RealDaemon {
    pub(crate) async fn execute_command(
        &self,
        request: CommandRequest,
    ) -> Result<Value, CommandError> {
        let request_started = Instant::now();
        let reservation = self
            .with_core(move |core| reserve(core, request))
            .await
            .map_err(internal_error)??;
        let (command, devices) = match reservation {
            Reservation::Recorded(response) => return Ok(response),
            Reservation::Dispatch(command, devices) => (Arc::new(command), devices),
        };

        let admit_until = request_started + ADMISSION_WINDOW;
        let deadline = request_started + COMMAND_BUDGET;
        let mut pending = devices.into_iter();
        let mut tasks = JoinSet::new();
        let mut first_error = None;
        loop {
            for device in pending.by_ref().take(MAX_PARALLEL_DEVICES - tasks.len()) {
                let daemon = self.clone();
                let command = Arc::clone(&command);
                tasks.spawn(async move {
                    daemon
                        .dispatch_device(command, Arc::new(device), admit_until, deadline)
                        .await
                });
            }
            let Some(completed) = tasks.join_next().await else {
                break;
            };
            // Persist independent outcomes even if another device encounters a storage error.
            if let Err(err) = completed
                .map_err(internal_error)
                .and_then(|outcome| outcome)
            {
                first_error.get_or_insert(err);
            }
        }
        if let Some(err) = first_error {
            return Err(err);
        }
        self.with_core(move |core| command.response(&core.conn))
            .await
            .map_err(internal_error)?
    }

    async fn dispatch_device(
        &self,
        command: Arc<ReservedCommand>,
        device: Arc<DeviceTargets>,
        admit_until: Instant,
        deadline: Instant,
    ) -> Result<(), CommandError> {
        let admission = if Instant::now() < admit_until {
            self.device_lane(command.request.home.as_str(), &device.device_id)
                .await
        } else {
            Err((
                ErrorCode::Busy,
                "command did not reach this device before the admission deadline".to_owned(),
            ))
        };
        let (permit, completion) = match admission {
            Ok(permit) => {
                let completion = self.write_device(&command, &device, deadline).await?;
                (Some(permit), completion)
            }
            Err(err) => (None, DeviceCompletion::rejected(&device, err)),
        };
        self.with_core(move |core| {
            // A caller can disappear while the worker still owns the commit.
            let _permit = permit;
            persist_device(core, &command, &device.device_id, completion)
        })
        .await
        .map_err(internal_error)?
    }

    async fn write_device(
        &self,
        command: &Arc<ReservedCommand>,
        device: &Arc<DeviceTargets>,
        deadline: Instant,
    ) -> Result<DeviceCompletion, CommandError> {
        let key = match &device.key_ref {
            Some(key_ref) => self.device_key(key_ref.clone()).await,
            None => Err((
                ErrorCode::Forbidden,
                "device missing keyring reference".to_owned(),
            )),
        };
        let checked_device = Arc::clone(device);
        let checked_command = Arc::clone(command);
        let preparation = self
            .with_core(move |core| prepare_device(&core.conn, &checked_command, &checked_device))
            .await
            .map_err(internal_error)?;
        let PreparedDevice {
            endpoint,
            writable,
            mut completion,
        } = match preparation {
            Ok(prepared) => prepared,
            Err(err) if err.0 == ErrorCode::InternalError => return Err(err),
            Err(err) => return Ok(DeviceCompletion::rejected(device, err)),
        };
        let key = match key {
            Ok(key) => key,
            Err(err) => {
                completion.targets.extend(
                    writable
                        .into_iter()
                        .map(|(channel, _)| (channel, ChannelCompletion::rejected(err.clone()))),
                );
                return Ok(completion);
            }
        };
        if writable.is_empty() {
            return Ok(completion);
        }
        let device_key = format!("{}:{}", command.request.home, device.device_id);
        let targets = writable
            .iter()
            .map(|(_, dp)| (*dp, command.request.desired))
            .collect::<Vec<_>>();
        let batch = lan::write_and_confirm_bools(
            &self.lan_pool,
            lan::LanEndpoint {
                device_key: &device_key,
                vendor_id: &endpoint.vendor_id,
                addr: &endpoint.addr,
                protocol: endpoint.protocol.as_deref(),
                local_key: &key,
            },
            &targets,
            deadline,
        )
        .await;
        if batch.outcomes.len() != writable.len() {
            return Err(internal_error(
                "LAN batch returned the wrong number of channel outcomes",
            ));
        }
        completion.observed = batch.observed;
        completion.targets.extend(
            writable
                .into_iter()
                .zip(batch.outcomes)
                .map(|((channel, _), outcome)| (channel, ChannelCompletion::from_lan(outcome))),
        );
        Ok(completion)
    }
}

struct PreparedDevice {
    endpoint: DeviceEndpoint,
    writable: Vec<(ChannelId, u16)>,
    completion: DeviceCompletion,
}

fn prepare_device(
    conn: &Connection,
    command: &ReservedCommand,
    device: &DeviceTargets,
) -> Result<PreparedDevice, CommandError> {
    let home = &command.request.home;
    // Revocation on one device also stops queued writes to the rest of the group.
    WriteAccess::load(conn, home, &command.actor)?.require_control(&command.channels)?;
    let endpoint = dp_write::load_endpoint(conn, home, device)?;
    let mut writable = Vec::new();
    let mut completion = DeviceCompletion::default();
    for channel in &device.channels {
        match dp_write::checked_lan_dp(
            conn,
            home,
            &device.device_id,
            &command.actor,
            channel,
            &command.channel_command_id(channel),
            command.request.expected_revision,
        ) {
            Ok(dp) => writable.push((channel.clone(), dp)),
            Err(err) if err.0 == ErrorCode::InternalError => return Err(err),
            Err(err) => completion
                .targets
                .push((channel.clone(), ChannelCompletion::rejected(err))),
        }
    }
    Ok(PreparedDevice {
        endpoint,
        writable,
        completion,
    })
}
