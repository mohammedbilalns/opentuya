//! Reserve command requests and reconstruct their durable IPC responses.

use crate::backend::{DaemonCore, now_ms};
use crate::backend_group::group_result;
use crate::dp_write::{CommandError, DeviceTargets, WriteAccess, internal_error, locate_devices};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};
use std::borrow::Cow;
use tuya_domain::{ChannelId, HomeId, PropertyValue, RequestId, UserId};
use tuya_ipc::{ErrorCode, IpcRequest, PROTOCOL_VERSION, error_frame};
use tuya_storage::command_requests::{self, CommandRequestKey, RequestTarget};
use tuya_storage::{
    StorageError, StoredCommand, StoredCommandStatus, get_command, list_group_channels,
};

pub(crate) enum CommandTarget {
    Channel(ChannelId),
    Group(String),
}

pub(crate) struct CommandRequest {
    pub(crate) home: HomeId,
    id: RequestId,
    target: CommandTarget,
    pub(crate) desired: bool,
    pub(crate) expected_revision: Option<u64>,
}

impl CommandRequest {
    pub(crate) fn parse(req: &IpcRequest, target: CommandTarget) -> Result<Self, CommandError> {
        let home = req
            .home
            .as_deref()
            .ok_or_else(|| invalid("home is required"))?;
        let home = HomeId::new(home).map_err(|err| invalid(&err.to_string()))?;
        let desired = req
            .value
            .ok_or_else(|| invalid("boolean value is required"))?;
        let id = RequestId::new(req.id.clone())
            .map_err(|err| (ErrorCode::InvalidRequestId, err.to_string()))?;
        if matches!(target, CommandTarget::Group(_)) && req.expected_revision.is_some() {
            return Err(invalid("expected revision requires a channel target"));
        }
        Ok(Self {
            home,
            id,
            target,
            desired,
            expected_revision: req.expected_revision,
        })
    }

    fn fingerprint(&self) -> String {
        let (operation, target) = match &self.target {
            CommandTarget::Channel(id) => ("channel.set", id.as_str()),
            CommandTarget::Group(id) => ("group.set", id.as_str()),
        };
        json!({
            "op": operation,
            "target": target,
            "value": self.desired,
            "expected_revision": self.expected_revision,
        })
        .to_string()
    }

    fn channels(&self, conn: &Connection) -> Result<Vec<ChannelId>, CommandError> {
        match &self.target {
            CommandTarget::Channel(channel) => Ok(vec![channel.clone()]),
            CommandTarget::Group(group) => {
                list_group_channels(conn, &self.home, group).map_err(|err| match err {
                    StorageError::Invariant { message } => (ErrorCode::NotFound, message),
                    other => internal_error(other),
                })
            }
        }
    }

    fn frame(&self, targets: Vec<RequestTarget>) -> Result<Value, CommandError> {
        let mut results = targets.into_iter().map(|target| {
            let raw = target
                .result_json
                .ok_or_else(|| internal_error("command result is still pending"))?;
            let result: Value = serde_json::from_str(&raw).map_err(internal_error)?;
            Ok((target.channel_id, result))
        });
        let id = self.id.as_str();
        match &self.target {
            CommandTarget::Channel(_) => {
                let (_, result) = results
                    .next()
                    .ok_or_else(|| internal_error("command result is missing"))??;
                let message = &result["detail"];
                if let Some(code) = result["code"].as_str() {
                    return Ok(
                        json!({ "v": PROTOCOL_VERSION, "event": "error", "id": id, "code": code, "message": message }),
                    );
                }
                Ok(
                    json!({ "v": PROTOCOL_VERSION, "event": "ok", "id": id, "status": result["status"], "message": message }),
                )
            }
            CommandTarget::Group(group) => {
                Ok(group_result(id, group, results.collect::<Result<_, _>>()?))
            }
        }
    }
}

pub(crate) struct ReservedCommand {
    pub(crate) request: CommandRequest,
    pub(crate) actor: UserId,
    pub(crate) channels: Vec<ChannelId>,
}

impl ReservedCommand {
    pub(crate) fn key(&self) -> CommandRequestKey<'_> {
        CommandRequestKey {
            home_id: self.request.home.as_str(),
            actor_id: self.actor.as_str(),
            request_id: self.request.id.as_str(),
        }
    }

    pub(crate) fn channel_command_id(&self, channel: &ChannelId) -> Cow<'_, str> {
        match self.request.target {
            CommandTarget::Channel(_) => Cow::Borrowed(self.request.id.as_str()),
            // A client cannot supply the separator in a request ID.
            CommandTarget::Group(_) => Cow::Owned(format!("{}:{channel}", self.request.id)),
        }
    }

    pub(crate) fn response(&self, conn: &Connection) -> Result<Value, CommandError> {
        let targets = command_requests::list_targets(conn, self.key()).map_err(internal_error)?;
        let access = WriteAccess::load(conn, &self.request.home, &self.actor)?;
        let channels = targets
            .iter()
            .map(|target| ChannelId::new(target.channel_id.as_str()).map_err(internal_error))
            .collect::<Result<Vec<_>, _>>()?;
        access.require_control(&channels)?;
        self.request.frame(targets)
    }
}

pub(crate) enum Reservation {
    Dispatch(ReservedCommand, Vec<DeviceTargets>),
    Recorded(Value),
}

pub(crate) fn reserve(
    core: &mut DaemonCore,
    request: CommandRequest,
) -> Result<Reservation, CommandError> {
    let actor = UserId::new(core.owner_id.as_str()).map_err(internal_error)?;
    let mut command = ReservedCommand {
        request,
        actor,
        channels: Vec::new(),
    };
    let key = command.key();
    let conn = core
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(internal_error)?;
    let access = WriteAccess::load(&conn, &command.request.home, &command.actor)?;
    access.require_control(&[])?;
    let fingerprint = command.request.fingerprint();
    if let Some(recorded) = command_requests::get_request(&conn, key).map_err(internal_error)? {
        if recorded.payload_json != fingerprint {
            return Err(invalid(
                "request id was already used with a different command",
            ));
        }
        if !recorded.complete {
            return Err((ErrorCode::Busy, "command is already pending".to_owned()));
        }
        return Ok(Reservation::Recorded(command.response(&conn)?));
    }

    let desired = serde_json::to_string(&PropertyValue::Bool(command.request.desired))
        .map_err(internal_error)?;
    if let Some(legacy) = get_command(&conn, &command.request.home, &command.actor, key.request_id)
        .map_err(internal_error)?
    {
        return legacy_response(&command.request, &access, legacy, &desired)
            .map(Reservation::Recorded);
    }
    let channels = command.request.channels(&conn)?;
    access.require_control(&channels)?;
    let devices = locate_devices(
        &conn,
        &command.request.home,
        &channels,
        command.request.expected_revision,
    )?;
    let now = now_ms();
    command_requests::insert_request(&conn, key, &fingerprint, now).map_err(internal_error)?;
    for (position, channel) in channels.iter().enumerate() {
        command_requests::insert_target(
            &conn,
            key,
            position,
            &StoredCommand {
                home_id: key.home_id.to_owned(),
                actor_id: key.actor_id.to_owned(),
                request_id: command.channel_command_id(channel).into_owned(),
                channel_id: channel.to_string(),
                expected_revision: command.request.expected_revision,
                desired_json: desired.clone(),
                status: StoredCommandStatus::Pending,
                created_ms: u64::try_from(now).map_err(internal_error)?,
                finished_ms: None,
            },
        )
        .map_err(internal_error)?;
    }
    if channels.is_empty() {
        command_requests::finish_request_if_complete(&conn, key, now).map_err(internal_error)?;
    }
    conn.commit().map_err(internal_error)?;
    command.channels = channels;
    Ok(Reservation::Dispatch(command, devices))
}

fn legacy_response(
    request: &CommandRequest,
    access: &WriteAccess,
    legacy: StoredCommand,
    desired: &str,
) -> Result<Value, CommandError> {
    let id = request.id.as_str();
    let stored_channel = ChannelId::new(legacy.channel_id).map_err(internal_error)?;
    access.require_control(std::slice::from_ref(&stored_channel))?;
    if !matches!(&request.target, CommandTarget::Channel(channel) if *channel == stored_channel)
        || legacy.desired_json != desired
        || legacy.expected_revision != request.expected_revision
    {
        return Err(invalid(
            "request id was already used with a different command",
        ));
    }
    let (status, message) = match legacy.status {
        StoredCommandStatus::Pending => {
            return Err((ErrorCode::Busy, "command is already pending".to_owned()));
        }
        StoredCommandStatus::Cancelled => {
            return Ok(error_frame(
                Some(id),
                ErrorCode::Forbidden,
                "command was cancelled",
            ));
        }
        StoredCommandStatus::Confirmed => ("confirmed", "matching report confirmed"),
        StoredCommandStatus::Failed => ("failed", "device did not confirm the command"),
        StoredCommandStatus::Unknown => ("unknown", "command outcome is unknown"),
    };
    Ok(
        json!({ "v": PROTOCOL_VERSION, "event": "ok", "id": id, "status": status, "message": message }),
    )
}

fn invalid(message: &str) -> CommandError {
    (ErrorCode::InvalidValue, message.to_owned())
}
