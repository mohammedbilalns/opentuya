//! Command validation, per-device queues, reconciliation, and restart recovery.

use crate::command_types::{
    ChannelState, CommandError, CommandRecord, CommandStatus, CommandStore, CommandTransport,
    EventHub, ObservationReport, PendingIntent, PollEvents, StateEvent, SubmitOutcome,
    WriteCommand,
};
use std::collections::{BTreeMap, VecDeque};
use tuya_domain::{ChannelId, ChannelKind, Clock, DeviceId, ObservationSource, PropertyValue};

/// Tuning parameters for [`CommandEngine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineConfig {
    pub per_device_queue_limit: usize,
    pub confirm_timeout_ms: u64,
    pub query_timeout_ms: u64,
    pub event_buffer_capacity: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            per_device_queue_limit: 8,
            confirm_timeout_ms: 2_000,
            query_timeout_ms: 1_000,
            event_buffer_capacity: 64,
        }
    }
}

/// Coordinates per-device command queues, durable request IDs, and state reconciliation.
pub struct CommandEngine {
    config: EngineConfig,
    channels: BTreeMap<ChannelId, ChannelState>,
    queues: BTreeMap<DeviceId, VecDeque<WriteCommand>>,
    in_flight: BTreeMap<DeviceId, PendingIntent>,
    events: EventHub,
}

impl CommandEngine {
    pub fn new(config: EngineConfig) -> Self {
        Self {
            events: EventHub::new(config.event_buffer_capacity),
            config,
            channels: BTreeMap::new(),
            queues: BTreeMap::new(),
            in_flight: BTreeMap::new(),
        }
    }

    pub fn register_channel(&mut self, channel_id: ChannelId, state: ChannelState) {
        self.queues.entry(state.device_id.clone()).or_default();
        self.channels.insert(channel_id, state);
    }

    pub fn channel_state(&self, channel_id: &ChannelId) -> Option<&ChannelState> {
        self.channels.get(channel_id)
    }

    pub fn queue_len(&self, device_id: &DeviceId) -> usize {
        self.queues.get(device_id).map_or(0, VecDeque::len)
    }

    pub fn in_flight(&self, device_id: &DeviceId) -> Option<&PendingIntent> {
        self.in_flight.get(device_id)
    }

    pub fn snapshot(&self) -> Vec<(ChannelId, ChannelState)> {
        self.channels
            .iter()
            .map(|(id, state)| (id.clone(), state.clone()))
            .collect()
    }

    pub fn poll_events(&self, since_cursor: u64) -> PollEvents {
        self.events.poll(since_cursor, || self.snapshot())
    }

    /// Validate, deduplicate, persist, and enqueue a write command before dispatch.
    pub fn submit(
        &mut self,
        cmd: WriteCommand,
        clock: &dyn Clock,
        store: &mut dyn CommandStore,
        transport: &dyn CommandTransport,
    ) -> Result<SubmitOutcome, CommandError> {
        let now_ms = clock.now_ms();
        if let Some(existing) = store.get_command(&cmd.home_id, &cmd.actor_id, &cmd.request_id)? {
            if existing.matches_request(&cmd) {
                return Ok(SubmitOutcome::Deduplicated {
                    request_id: cmd.request_id,
                    status: existing.status,
                });
            }
            return Err(CommandError::RequestIdConflict(cmd.request_id));
        }

        if !store.may_control(&cmd.home_id, &cmd.actor_id, &cmd.channel_id, now_ms)? {
            return Err(CommandError::Forbidden);
        }

        let state = self
            .channels
            .get(&cmd.channel_id)
            .ok_or_else(|| CommandError::UnknownChannel(cmd.channel_id.clone()))?;
        if state.home_id != cmd.home_id {
            return Err(CommandError::Forbidden);
        }
        if state.device_id != cmd.device_id {
            return Err(CommandError::UnknownDevice(cmd.device_id.clone()));
        }
        validate_channel_and_value(state, &cmd, transport)?;

        if let Some(expected) = cmd.expected_revision
            && expected != state.revision
        {
            return Err(CommandError::RevisionConflict {
                expected,
                actual: state.revision,
            });
        }

        let queue = self
            .queues
            .get(&cmd.device_id)
            .ok_or_else(|| CommandError::UnknownDevice(cmd.device_id.clone()))?;
        if queue.len() >= self.config.per_device_queue_limit {
            return Err(CommandError::Busy {
                device_id: cmd.device_id,
                limit: self.config.per_device_queue_limit,
            });
        }

        // Persist the pending request record BEFORE enqueueing or dispatching.
        let record = CommandRecord {
            home_id: cmd.home_id.clone(),
            actor_id: cmd.actor_id.clone(),
            request_id: cmd.request_id.clone(),
            channel_id: cmd.channel_id.clone(),
            expected_revision: cmd.expected_revision,
            desired: cmd.desired.clone(),
            status: CommandStatus::Pending,
            created_ms: now_ms,
            finished_ms: None,
        };
        store.insert_pending(&record)?;

        let req_id = cmd.request_id.clone();
        self.queues
            .entry(cmd.device_id.clone())
            .or_default()
            .push_back(cmd);
        Ok(SubmitOutcome::Accepted { request_id: req_id })
    }

    /// Dispatch at most one queued command per idle device so independent devices progress concurrently.
    pub fn dispatch_ready(
        &mut self,
        clock: &dyn Clock,
        store: &mut dyn CommandStore,
        transport: &mut dyn CommandTransport,
    ) {
        let now_ms = clock.now_ms();
        let device_ids: Vec<DeviceId> = self.queues.keys().cloned().collect();
        for device_id in device_ids {
            if self.in_flight.contains_key(&device_id) {
                continue;
            }
            let Some(cmd) = self
                .queues
                .get_mut(&device_id)
                .and_then(VecDeque::pop_front)
            else {
                continue;
            };

            // Recheck current permissions at dispatch time.
            let permitted = store
                .may_control(&cmd.home_id, &cmd.actor_id, &cmd.channel_id, now_ms)
                .unwrap_or(false);
            if !permitted {
                let _ = store.finish_command(
                    &cmd.home_id,
                    &cmd.actor_id,
                    &cmd.request_id,
                    CommandStatus::Cancelled,
                    now_ms,
                );
                let rev = self.channels.get(&cmd.channel_id).map_or(0, |s| s.revision);
                self.events.publish(StateEvent::CommandResult {
                    request_id: cmd.request_id,
                    channel_id: cmd.channel_id,
                    status: CommandStatus::Cancelled,
                    revision: rev,
                });
                continue;
            }

            let Some(source) = self
                .channels
                .get(&cmd.channel_id)
                .and_then(|s| select_transport_before_dispatch(s, &device_id, transport))
            else {
                let _ = store.finish_command(
                    &cmd.home_id,
                    &cmd.actor_id,
                    &cmd.request_id,
                    CommandStatus::Failed,
                    now_ms,
                );
                let rev = self.channels.get(&cmd.channel_id).map_or(0, |s| s.revision);
                self.events.publish(StateEvent::CommandResult {
                    request_id: cmd.request_id,
                    channel_id: cmd.channel_id,
                    status: CommandStatus::Failed,
                    revision: rev,
                });
                continue;
            };

            if transport
                .send_write(source, &device_id, &cmd.channel_id, &cmd.desired)
                .is_err()
            {
                // Never replay on cloud after a LAN dispatch attempt errors ambiguously.
                let status = if source == ObservationSource::Lan {
                    CommandStatus::Unknown
                } else {
                    CommandStatus::Failed
                };
                let _ = store.finish_command(
                    &cmd.home_id,
                    &cmd.actor_id,
                    &cmd.request_id,
                    status,
                    now_ms,
                );
                let rev = self.channels.get(&cmd.channel_id).map_or(0, |s| s.revision);
                self.events.publish(StateEvent::CommandResult {
                    request_id: cmd.request_id,
                    channel_id: cmd.channel_id,
                    status,
                    revision: rev,
                });
                continue;
            }

            let intent = PendingIntent {
                home_id: cmd.home_id,
                actor_id: cmd.actor_id,
                request_id: cmd.request_id,
                channel_id: cmd.channel_id.clone(),
                desired: cmd.desired,
                dispatched_via: source,
                dispatched_ms: now_ms,
                deadline_ms: now_ms.saturating_add(self.config.confirm_timeout_ms),
                queried_once: false,
            };
            if let Some(state) = self.channels.get_mut(&cmd.channel_id) {
                state.pending = Some(intent.clone());
            }
            self.in_flight.insert(device_id, intent);
        }
    }

    /// Merge a fresh report (physical change, partial update, or confirmation) without losing sibling state.
    pub fn apply_report(
        &mut self,
        report: ObservationReport,
        store: &mut dyn CommandStore,
    ) -> Result<bool, CommandError> {
        let Some(state) = self.channels.get_mut(&report.channel_id) else {
            return Err(CommandError::UnknownChannel(report.channel_id));
        };
        if state.device_id != report.device_id {
            return Err(CommandError::UnknownDevice(report.device_id));
        }
        // Ignore out-of-order older snapshots so fresher state never regresses.
        if state
            .observed_ms
            .is_some_and(|current| report.observed_ms < current)
        {
            return Ok(false);
        }

        let new_revision = state.revision.saturating_add(1);
        state.observed_value = Some(report.value.clone());
        state.observed_ms = Some(report.observed_ms);
        state.source = Some(report.source);
        state.revision = new_revision;

        store.upsert_observation(
            &state.home_id,
            &report.channel_id,
            &report.value,
            report.source,
            new_revision,
            report.observed_ms,
        )?;

        self.events.publish(StateEvent::Observed {
            channel_id: report.channel_id.clone(),
            value: report.value.clone(),
            source: report.source,
            revision: new_revision,
            observed_ms: report.observed_ms,
        });

        let matched = self
            .in_flight
            .get(&report.device_id)
            .filter(|pending| {
                pending.channel_id == report.channel_id
                    && pending.desired == report.value
                    && report.observed_ms >= pending.dispatched_ms
            })
            .cloned();
        if let Some(pending) = matched {
            self.in_flight.remove(&report.device_id);
            state.pending = None;
            store.finish_command(
                &pending.home_id,
                &pending.actor_id,
                &pending.request_id,
                CommandStatus::Confirmed,
                report.observed_ms,
            )?;
            self.events.publish(StateEvent::CommandResult {
                request_id: pending.request_id,
                channel_id: pending.channel_id,
                status: CommandStatus::Confirmed,
                revision: new_revision,
            });
        }
        Ok(true)
    }

    /// Advance deadlines: query once when confirmation is missing, then yield `Unknown`.
    pub fn tick_deadlines(
        &mut self,
        clock: &dyn Clock,
        store: &mut dyn CommandStore,
        transport: &mut dyn CommandTransport,
    ) {
        let now_ms = clock.now_ms();
        let due_devices: Vec<DeviceId> = self
            .in_flight
            .iter()
            .filter(|(_, p)| now_ms >= p.deadline_ms)
            .map(|(d, _)| d.clone())
            .collect();

        for device_id in due_devices {
            let Some(mut pending) = self.in_flight.remove(&device_id) else {
                continue;
            };
            if !pending.queried_once {
                pending.queried_once = true;
                pending.deadline_ms = now_ms.saturating_add(self.config.query_timeout_ms);
                let _ =
                    transport.query_status(pending.dispatched_via, &device_id, &pending.channel_id);
                if let Some(state) = self.channels.get_mut(&pending.channel_id) {
                    state.pending = Some(pending.clone());
                }
                self.in_flight.insert(device_id, pending);
                continue;
            }

            let rev = self
                .channels
                .get(&pending.channel_id)
                .map_or(0, |s| s.revision);
            if let Some(state) = self.channels.get_mut(&pending.channel_id) {
                state.pending = None;
            }
            let _ = store.finish_command(
                &pending.home_id,
                &pending.actor_id,
                &pending.request_id,
                CommandStatus::Unknown,
                now_ms,
            );
            self.events.publish(StateEvent::CommandResult {
                request_id: pending.request_id,
                channel_id: pending.channel_id,
                status: CommandStatus::Unknown,
                revision: rev,
            });
        }
    }

    /// Mark interrupted `pending` rows `unknown` and reconcile read-only without repeating writes.
    pub fn recover_after_restart(
        &mut self,
        clock: &dyn Clock,
        store: &mut dyn CommandStore,
        transport: &mut dyn CommandTransport,
    ) -> Result<Vec<CommandRecord>, CommandError> {
        let interrupted = store.recover_interrupted_pending(clock.now_ms())?;
        for record in &interrupted {
            if let Some(state) = self.channels.get(&record.channel_id) {
                let source = if transport.lan_available(&state.device_id) {
                    ObservationSource::Lan
                } else {
                    ObservationSource::Cloud
                };
                let _ = transport.query_status(source, &state.device_id, &record.channel_id);
                self.events.publish(StateEvent::CommandResult {
                    request_id: record.request_id.clone(),
                    channel_id: record.channel_id.clone(),
                    status: CommandStatus::Unknown,
                    revision: state.revision,
                });
            }
        }
        Ok(interrupted)
    }
}

fn validate_channel_and_value(
    state: &ChannelState,
    cmd: &WriteCommand,
    transport: &dyn CommandTransport,
) -> Result<(), CommandError> {
    if state.kind == ChannelKind::Unknown {
        return Err(CommandError::ReadOnly);
    }
    if select_transport_before_dispatch(state, &cmd.device_id, transport).is_none() {
        return if state.lan_verified || state.cloud_verified {
            Err(CommandError::Offline(cmd.device_id.clone()))
        } else {
            Err(CommandError::UnverifiedMapping)
        };
    }
    match (state.kind, &cmd.desired) {
        (ChannelKind::Switch | ChannelKind::MasterSwitch, PropertyValue::Bool(_)) => Ok(()),
        (ChannelKind::Switch | ChannelKind::MasterSwitch, _) => Err(CommandError::InvalidValue(
            "switch requires boolean".to_owned(),
        )),
        (ChannelKind::Unknown, _) => Err(CommandError::ReadOnly),
    }?;
    if let (PropertyValue::Integer(n), Some((min, max))) = (&cmd.desired, state.int_range)
        && (*n < min || *n > max)
    {
        return Err(CommandError::InvalidValue(format!(
            "value {n} outside allowed range {min}..={max}"
        )));
    }
    Ok(())
}

fn select_transport_before_dispatch(
    state: &ChannelState,
    device_id: &DeviceId,
    transport: &dyn CommandTransport,
) -> Option<ObservationSource> {
    if state.lan_verified && transport.lan_available(device_id) {
        return Some(ObservationSource::Lan);
    }
    if state.cloud_verified && transport.cloud_available(device_id) {
        return Some(ObservationSource::Cloud);
    }
    None
}
