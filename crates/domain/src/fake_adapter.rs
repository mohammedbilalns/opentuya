//! Deterministic fake device adapter supporting delays, disconnects, and duplicates.

use crate::adapter_event::{AdapterError, DeviceEvent};
use crate::clock::{Clock, FakeClock};
use crate::id::{ChannelId, DeviceId, RequestId};
use crate::model::{
    ChannelKind, ConnectionState, Device, ObservationSource, ObservedState, PropertyValue,
};
use std::collections::BTreeMap;

/// Default upper bound on queued undispatched events in [`FakeAdapter`].
pub const MAX_PENDING_EVENTS: usize = 256;

struct SimulatedDevice {
    device: Device,
    report_delay_ms: u64,
    extra_duplicates: usize,
    unsupported_base: bool,
}

struct ScheduledEvent {
    deliver_at_ms: u64,
    apply_observation: bool,
    event: DeviceEvent,
}

/// Pure in-memory simulator with manually controlled time.
pub struct FakeAdapter {
    clock: FakeClock,
    devices: BTreeMap<DeviceId, SimulatedDevice>,
    scheduled: Vec<ScheduledEvent>,
    next_event_id: u64,
    max_pending_events: usize,
}

impl FakeAdapter {
    /// Create a fake adapter seeded with the provided devices.
    pub fn new(clock: FakeClock, devices: impl IntoIterator<Item = Device>) -> Self {
        let mut map = BTreeMap::new();
        for device in devices {
            let unsupported_base = device.state() == ConnectionState::Unsupported;
            map.insert(
                device.id().clone(),
                SimulatedDevice {
                    device,
                    report_delay_ms: 0,
                    extra_duplicates: 0,
                    unsupported_base,
                },
            );
        }
        Self {
            clock,
            devices: map,
            scheduled: Vec::new(),
            next_event_id: 1,
            max_pending_events: MAX_PENDING_EVENTS,
        }
    }

    /// Override the maximum number of queued events before returning `QueueFull`.
    pub fn with_queue_limit(mut self, limit: usize) -> Self {
        self.max_pending_events = limit;
        self
    }

    pub fn clock(&self) -> &FakeClock {
        &self.clock
    }

    pub fn device(&self, device_id: &DeviceId) -> Option<&Device> {
        self.devices.get(device_id).map(|entry| &entry.device)
    }

    pub fn configure_report_delay(
        &mut self,
        device_id: &DeviceId,
        delay_ms: u64,
    ) -> Result<(), AdapterError> {
        let entry = self
            .devices
            .get_mut(device_id)
            .ok_or_else(|| AdapterError::UnknownDevice(device_id.clone()))?;
        entry.report_delay_ms = delay_ms;
        Ok(())
    }

    /// Emit `extra_copies` duplicate report events sharing the original `event_id`.
    pub fn configure_duplicate_count(
        &mut self,
        device_id: &DeviceId,
        extra_copies: usize,
    ) -> Result<(), AdapterError> {
        let entry = self
            .devices
            .get_mut(device_id)
            .ok_or_else(|| AdapterError::UnknownDevice(device_id.clone()))?;
        entry.extra_duplicates = extra_copies;
        Ok(())
    }

    /// Mark a device offline and drop any in-flight scheduled reports for it.
    pub fn disconnect(&mut self, device_id: &DeviceId) -> Result<(), AdapterError> {
        let entry = self
            .devices
            .get_mut(device_id)
            .ok_or_else(|| AdapterError::UnknownDevice(device_id.clone()))?;
        entry.device.set_state(ConnectionState::Offline);
        self.scheduled
            .retain(|item| item.event.device_id() != device_id);
        self.enqueue_connection_event(device_id.clone(), ConnectionState::Offline)
    }

    /// Restore a device's connection state (keeping unsupported devices unsupported).
    pub fn reconnect(&mut self, device_id: &DeviceId) -> Result<(), AdapterError> {
        let next_state = {
            let entry = self
                .devices
                .get_mut(device_id)
                .ok_or_else(|| AdapterError::UnknownDevice(device_id.clone()))?;
            let state = if entry.unsupported_base {
                ConnectionState::Unsupported
            } else {
                ConnectionState::Online
            };
            entry.device.set_state(state);
            state
        };
        self.enqueue_connection_event(device_id.clone(), next_state)
    }

    /// Submit a write command without mutating observed state until its report arrives.
    ///
    /// Returns the `event_id` shared by the matching report and any configured duplicates.
    pub fn send_write(
        &mut self,
        _request_id: &RequestId,
        device_id: &DeviceId,
        channel_id: &ChannelId,
        value: PropertyValue,
    ) -> Result<u64, AdapterError> {
        let (dp, deliver_at_ms, copies) = self.validate_write(device_id, channel_id, &value)?;
        self.ensure_capacity(copies)?;
        let event_id = self.alloc_event_id();
        for copy_idx in 0..copies {
            self.scheduled.push(ScheduledEvent {
                deliver_at_ms,
                apply_observation: copy_idx == 0,
                event: DeviceEvent::Reported {
                    event_id,
                    device_id: device_id.clone(),
                    channel_id: channel_id.clone(),
                    dp,
                    value: value.clone(),
                    observed_ms: deliver_at_ms,
                },
            });
        }
        Ok(event_id)
    }

    /// Manually enqueue a duplicate event without re-applying observed state.
    pub fn inject_duplicate(&mut self, event: DeviceEvent) -> Result<(), AdapterError> {
        self.ensure_capacity(1)?;
        self.scheduled.push(ScheduledEvent {
            deliver_at_ms: self.clock.now_ms(),
            apply_observation: false,
            event,
        });
        Ok(())
    }

    /// Enqueue current observations for an online device.
    pub fn request_snapshot(&mut self, device_id: &DeviceId) -> Result<(), AdapterError> {
        let now_ms = self.clock.now_ms();
        let entry = self
            .devices
            .get(device_id)
            .ok_or_else(|| AdapterError::UnknownDevice(device_id.clone()))?;
        if entry.device.state() == ConnectionState::Offline {
            return Err(AdapterError::Offline(device_id.clone()));
        }
        let reports: Vec<(ChannelId, u16, PropertyValue)> = entry
            .device
            .channels()
            .iter()
            .filter_map(|ch| Some((ch.id().clone(), ch.lan_dp()?, ch.observed()?.value.clone())))
            .collect();
        self.ensure_capacity(reports.len())?;
        for (channel_id, dp, value) in reports {
            let event_id = self.alloc_event_id();
            self.scheduled.push(ScheduledEvent {
                deliver_at_ms: now_ms,
                apply_observation: false,
                event: DeviceEvent::Reported {
                    event_id,
                    device_id: device_id.clone(),
                    channel_id,
                    dp,
                    value,
                    observed_ms: now_ms,
                },
            });
        }
        Ok(())
    }

    /// Drain every event scheduled at or before the clock's current timestamp.
    pub fn drain_ready(&mut self) -> Vec<DeviceEvent> {
        let now_ms = self.clock.now_ms();
        let mut ready = Vec::new();
        let mut pending = Vec::new();
        for item in self.scheduled.drain(..) {
            if item.deliver_at_ms <= now_ms {
                ready.push(item);
            } else {
                pending.push(item);
            }
        }
        self.scheduled = pending;
        ready.sort_by_key(|item| {
            (
                item.deliver_at_ms,
                item.event.event_id(),
                !item.apply_observation,
            )
        });

        let mut emitted = Vec::with_capacity(ready.len());
        for item in ready {
            if item.apply_observation {
                self.apply_observation(&item.event);
            }
            emitted.push(item.event);
        }
        emitted
    }

    fn validate_write(
        &self,
        device_id: &DeviceId,
        channel_id: &ChannelId,
        value: &PropertyValue,
    ) -> Result<(u16, u64, usize), AdapterError> {
        let entry = self
            .devices
            .get(device_id)
            .ok_or_else(|| AdapterError::UnknownDevice(device_id.clone()))?;
        match entry.device.state() {
            ConnectionState::Locked => return Err(AdapterError::Locked(device_id.clone())),
            ConnectionState::Connecting => return Err(AdapterError::Connecting(device_id.clone())),
            ConnectionState::Offline => return Err(AdapterError::Offline(device_id.clone())),
            ConnectionState::Unsupported => {
                return Err(AdapterError::Unsupported(device_id.clone()));
            }
            ConnectionState::Online | ConnectionState::Stale => {}
        }
        let channel =
            entry
                .device
                .channel(channel_id)
                .ok_or_else(|| AdapterError::UnknownChannel {
                    device_id: device_id.clone(),
                    channel_id: channel_id.clone(),
                })?;
        if channel.kind() == ChannelKind::Unknown {
            return Err(AdapterError::ReadOnlyChannel {
                device_id: device_id.clone(),
                channel_id: channel_id.clone(),
            });
        }
        if !channel.is_writable() {
            return Err(AdapterError::UnverifiedMapping {
                device_id: device_id.clone(),
                channel_id: channel_id.clone(),
            });
        }
        if !matches!(value, PropertyValue::Bool(_)) {
            return Err(AdapterError::InvalidValue {
                device_id: device_id.clone(),
                channel_id: channel_id.clone(),
            });
        }
        let dp = channel
            .lan_dp()
            .ok_or_else(|| AdapterError::UnverifiedMapping {
                device_id: device_id.clone(),
                channel_id: channel_id.clone(),
            })?;
        let deliver_at_ms = self.clock.now_ms().saturating_add(entry.report_delay_ms);
        Ok((dp, deliver_at_ms, entry.extra_duplicates.saturating_add(1)))
    }

    fn apply_observation(&mut self, event: &DeviceEvent) {
        let DeviceEvent::Reported {
            device_id,
            channel_id,
            value,
            observed_ms,
            ..
        } = event
        else {
            return;
        };
        let Some(entry) = self.devices.get_mut(device_id) else {
            return;
        };
        let Some(channel) = entry.device.channel_mut(channel_id) else {
            return;
        };
        let revision = channel
            .observed()
            .map_or(1, |obs| obs.revision.saturating_add(1));
        channel.set_observed(ObservedState {
            value: value.clone(),
            source: ObservationSource::Lan,
            revision,
            observed_ms: *observed_ms,
        });
    }

    fn enqueue_connection_event(
        &mut self,
        device_id: DeviceId,
        state: ConnectionState,
    ) -> Result<(), AdapterError> {
        self.ensure_capacity(1)?;
        let now_ms = self.clock.now_ms();
        let event_id = self.alloc_event_id();
        self.scheduled.push(ScheduledEvent {
            deliver_at_ms: now_ms,
            apply_observation: false,
            event: DeviceEvent::ConnectionChanged {
                event_id,
                device_id,
                state,
                at_ms: now_ms,
            },
        });
        Ok(())
    }

    fn ensure_capacity(&self, additional: usize) -> Result<(), AdapterError> {
        if self.scheduled.len().saturating_add(additional) > self.max_pending_events {
            return Err(AdapterError::QueueFull {
                limit: self.max_pending_events,
            });
        }
        Ok(())
    }

    fn alloc_event_id(&mut self) -> u64 {
        let id = self.next_event_id;
        self.next_event_id = self.next_event_id.saturating_add(1);
        id
    }
}
