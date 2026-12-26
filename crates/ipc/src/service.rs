//! Fake-adapter-backed IPC application state, resolution rules, and event bus.

use crate::protocol::{
    DEFAULT_SUBSCRIBER_QUEUE, ErrorCode, IpcRequest, PROTOCOL_VERSION, error_frame,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use tokio::sync::mpsc::{self, Receiver, Sender, error::TrySendError};
use tuya_domain::trace::mask_identifier;
use tuya_domain::{
    AdapterError, Channel, ChannelId, ChannelKind, ConnectionState, Device, DeviceEvent, DeviceId,
    DisplayName, FakeAdapter, FakeClock, Home, HomeId, ObservationSource, ObservedState,
    PropertyValue, RequestId, UserId, fixtures,
};

/// Home-scoped channel group definition used by `group.set`.
#[derive(Debug, Clone)]
pub struct GroupEntry {
    pub id: String,
    pub name: String,
    pub channels: Vec<(DeviceId, ChannelId)>,
}

/// Sequenced event retained in the bounded ring buffer for cursor checks.
#[derive(Debug, Clone)]
struct BufferedEvent {
    seq: u64,
    payload: Value,
}

/// Shared IPC state serving the fake adapter with non-blocking subscriber fan-out.
pub struct IpcState {
    instance_id: String,
    homes: BTreeMap<HomeId, Home>,
    device_homes: BTreeMap<DeviceId, HomeId>,
    groups: BTreeMap<(HomeId, String), GroupEntry>,
    adapter: FakeAdapter,
    clock: FakeClock,
    next_seq: u64,
    ring_capacity: usize,
    ring: VecDeque<BufferedEvent>,
    subscribers: Vec<Sender<Value>>,
    subscriber_queue: usize,
}

impl IpcState {
    /// Seed synthetic fixtures matching the CLI examples in `docs/architecture.md`.
    pub fn with_synthetic_fixtures(instance_id: impl Into<String>) -> Result<Self, String> {
        let clock = FakeClock::new(fixtures::FIXTURE_EPOCH_MS);
        let owner_id = UserId::new("usr_syn_owner").map_err(|e| e.to_string())?;
        let h1 = HomeId::new("h1").map_err(|e| e.to_string())?;
        let home = Home::new(
            h1.clone(),
            DisplayName::new("Example Home").map_err(|e| e.to_string())?,
            owner_id,
        );

        let dev_hall = build_hall_device(&h1)?;
        let dev_two = build_relocated_device(
            fixtures::two_channel_device().map_err(|e| e.to_string())?,
            &h1,
        )?;
        let dev_unknown =
            build_relocated_device(fixtures::unknown_device().map_err(|e| e.to_string())?, &h1)?;
        let dev_offline =
            build_relocated_device(fixtures::offline_device().map_err(|e| e.to_string())?, &h1)?;
        let devices = vec![dev_hall, dev_two, dev_unknown, dev_offline];

        let mut device_homes = BTreeMap::new();
        for dev in &devices {
            device_homes.insert(dev.id().clone(), h1.clone());
        }
        let mut homes = BTreeMap::new();
        homes.insert(h1.clone(), home);

        let mut groups = BTreeMap::new();
        groups.insert(
            (h1.clone(), "evening-lights".to_owned()),
            GroupEntry {
                id: "evening-lights".to_owned(),
                name: "Evening Lights".to_owned(),
                channels: vec![
                    (
                        DeviceId::new("dev_hall").map_err(|e| e.to_string())?,
                        ChannelId::new("ch_porch").map_err(|e| e.to_string())?,
                    ),
                    (
                        DeviceId::new("dev_syn_two").map_err(|e| e.to_string())?,
                        ChannelId::new("ch_syn_two_1").map_err(|e| e.to_string())?,
                    ),
                ],
            },
        );
        Ok(Self {
            instance_id: instance_id.into(),
            homes,
            device_homes,
            groups,
            adapter: FakeAdapter::new(clock.clone(), devices),
            clock,
            next_seq: 1,
            ring_capacity: 64,
            ring: VecDeque::new(),
            subscribers: Vec::new(),
            subscriber_queue: DEFAULT_SUBSCRIBER_QUEUE,
        })
    }

    pub fn with_subscriber_queue(mut self, capacity: usize) -> Self {
        self.subscriber_queue = capacity.max(1);
        self
    }

    pub fn with_ring_capacity(mut self, capacity: usize) -> Self {
        self.ring_capacity = capacity.max(1);
        self
    }

    /// Add an extra home (used to test ambiguous display-name rejection).
    pub fn add_home(&mut self, id: HomeId, name: DisplayName, owner_id: UserId) {
        self.homes.insert(id.clone(), Home::new(id, name, owner_id));
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub fn cursor(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    /// Handle one non-streaming request and return the single JSON response line.
    pub fn handle_request(&mut self, req: &IpcRequest) -> Value {
        match req.op.as_str() {
            "discover" => self.op_discover(req),
            "device.inspect" => self.op_device_inspect(req),
            "status" => self.op_status(req),
            "channel.set" => self.op_channel_set(req),
            "group.set" => self.op_group_set(req),
            other => error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                format!("unknown operation {other:?}"),
            ),
        }
    }

    /// Register a dedicated bounded subscription stream and return its initial snapshot/resync.
    pub fn open_subscription(
        &mut self,
        req: &IpcRequest,
    ) -> Result<(Value, Receiver<Value>), Value> {
        let home_id = self.resolve_home(req.home.as_deref(), &req.id)?;
        let channels = self.snapshot_channels(&home_id);
        let oldest = self.ring.front().map_or(self.next_seq, |ev| ev.seq);
        let needs_resync = match (req.instance_id.as_deref(), req.since_cursor) {
            (Some(prev_inst), _) if prev_inst != self.instance_id => Some("daemon_restarted"),
            (_, Some(since)) if since.saturating_add(1) < oldest => Some("cursor_expired"),
            _ => None,
        };
        let initial = match needs_resync {
            Some(reason) => json!({
                "v": PROTOCOL_VERSION,
                "event": "resync",
                "id": req.id,
                "instance_id": self.instance_id,
                "cursor": self.cursor(),
                "reason": reason,
                "home": home_id.as_str(),
                "channels": channels,
            }),
            None => json!({
                "v": PROTOCOL_VERSION,
                "event": "snapshot",
                "id": req.id,
                "instance_id": self.instance_id,
                "cursor": self.cursor(),
                "home": home_id.as_str(),
                "channels": channels,
            }),
        };
        let (tx, rx) = mpsc::channel(self.subscriber_queue);
        if needs_resync.is_none()
            && let Some(since) = req.since_cursor
        {
            for ev in &self.ring {
                if ev.seq > since {
                    let _ = tx.try_send(ev.payload.clone());
                }
            }
        }
        self.subscribers.push(tx);
        Ok((initial, rx))
    }

    fn op_discover(&self, req: &IpcRequest) -> Value {
        let devices: Vec<Value> = self
            .device_homes
            .keys()
            .filter_map(|id| self.adapter.device(id))
            .map(|d| {
                json!({
                    "id": d.id().as_str(),
                    "name": d.name().as_str(),
                    "vendor_masked": mask_identifier(d.vendor_id()),
                    "state": d.state(),
                    "channels": d.channels().len(),
                })
            })
            .collect();
        json!({
            "v": PROTOCOL_VERSION,
            "event": "discover.result",
            "id": req.id,
            "devices": devices,
        })
    }

    fn op_device_inspect(&self, req: &IpcRequest) -> Value {
        let Some(target) = req.device.as_deref() else {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "missing device field",
            );
        };
        let dev_id = match self.resolve_device(target) {
            Ok(id) => id,
            Err((code, msg)) => return error_frame(Some(&req.id), code, msg),
        };
        let Some(dev) = self.adapter.device(&dev_id) else {
            return error_frame(Some(&req.id), ErrorCode::NotFound, "device not found");
        };
        let channels: Vec<Value> = dev
            .channels()
            .iter()
            .map(|ch| {
                json!({
                    "id": ch.id().as_str(),
                    "name": ch.name().as_str(),
                    "kind": ch.kind(),
                    "lan_dp": ch.lan_dp(),
                    "lan_verified": ch.lan_verified(),
                    "writable": ch.is_writable(),
                    "observed": ch.observed(),
                })
            })
            .collect();
        json!({
            "v": PROTOCOL_VERSION,
            "event": "device.inspect",
            "id": req.id,
            "device": {
                "id": dev.id().as_str(),
                "home": dev.home_id().as_str(),
                "name": dev.name().as_str(),
                "vendor_masked": mask_identifier(dev.vendor_id()),
                "state": dev.state(),
                "channels": channels,
            },
        })
    }

    fn op_status(&self, req: &IpcRequest) -> Value {
        let home_id = match self.resolve_home(req.home.as_deref(), &req.id) {
            Ok(h) => h,
            Err(frame) => return frame,
        };
        json!({
            "v": PROTOCOL_VERSION,
            "event": "status",
            "id": req.id,
            "instance_id": self.instance_id,
            "cursor": self.cursor(),
            "home": home_id.as_str(),
            "channels": self.snapshot_channels(&home_id),
        })
    }

    fn op_channel_set(&mut self, req: &IpcRequest) -> Value {
        let home_id = match self.resolve_home(req.home.as_deref(), &req.id) {
            Ok(h) => h,
            Err(frame) => return frame,
        };
        let (Some(target), Some(value)) = (req.channel.as_deref(), req.value) else {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "channel.set requires channel and boolean value",
            );
        };
        let (dev_id, ch_id) = match self.resolve_channel(&home_id, target) {
            Ok(pair) => pair,
            Err((code, msg)) => return error_frame(Some(&req.id), code, msg),
        };
        if let Some(expected) = req.expected_revision {
            let actual = self
                .adapter
                .device(&dev_id)
                .and_then(|d| d.channel(&ch_id))
                .and_then(|c| c.observed())
                .map_or(0, |o| o.revision);
            if expected != actual {
                return error_frame(
                    Some(&req.id),
                    ErrorCode::RevisionConflict,
                    format!("stale revision: expected {expected}, actual {actual}"),
                );
            }
        }
        match self.execute_single_write(&req.id, &home_id, &dev_id, &ch_id, value) {
            Ok(frame) => frame,
            Err((code, msg)) => error_frame(Some(&req.id), code, msg),
        }
    }

    fn op_group_set(&mut self, req: &IpcRequest) -> Value {
        let home_id = match self.resolve_home(req.home.as_deref(), &req.id) {
            Ok(h) => h,
            Err(frame) => return frame,
        };
        let (Some(target), Some(value)) = (req.group.as_deref(), req.value) else {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "group.set requires group and boolean value",
            );
        };
        let group = match self.resolve_group(&home_id, target) {
            Ok(g) => g,
            Err((code, msg)) => return error_frame(Some(&req.id), code, msg),
        };
        let mut results = Vec::with_capacity(group.channels.len());
        let mut ok_count = 0usize;
        let mut err_count = 0usize;
        for (dev_id, ch_id) in group.channels {
            let child_id = format!("{}_{}", req.id, ch_id.as_str());
            match self.execute_single_write(&child_id, &home_id, &dev_id, &ch_id, value) {
                Ok(frame) => {
                    ok_count += 1;
                    results.push(frame);
                }
                Err((code, msg)) => {
                    err_count += 1;
                    results.push(json!({
                        "channel": ch_id.as_str(),
                        "status": "failed",
                        "code": code.as_str(),
                        "message": msg,
                    }));
                }
            }
        }
        let status = match (ok_count, err_count) {
            (_, 0) => "confirmed",
            (0, _) => "failed",
            _ => "partial",
        };
        json!({
            "v": PROTOCOL_VERSION,
            "event": "group.result",
            "id": req.id,
            "home": home_id.as_str(),
            "group": group.id,
            "status": status,
            "results": results,
        })
    }

    fn execute_single_write(
        &mut self,
        req_id: &str,
        home_id: &HomeId,
        dev_id: &DeviceId,
        ch_id: &ChannelId,
        value: bool,
    ) -> Result<Value, (ErrorCode, String)> {
        let parsed_req = RequestId::new(req_id.to_owned())
            .map_err(|e| (ErrorCode::InvalidRequestId, e.to_string()))?;
        self.adapter
            .send_write(&parsed_req, dev_id, ch_id, PropertyValue::Bool(value))
            .map_err(map_adapter_error)?;
        self.clock.advance_ms(10);
        let events = self.adapter.drain_ready();
        let confirmed = events.into_iter().any(|ev| {
            matches!(
                ev,
                DeviceEvent::Reported {
                    ref channel_id,
                    value: PropertyValue::Bool(v),
                    ..
                } if channel_id == ch_id && v == value
            )
        });
        let revision = self
            .adapter
            .device(dev_id)
            .and_then(|d| d.channel(ch_id))
            .and_then(|c| c.observed())
            .map_or(0, |o| o.revision);
        let status = if confirmed { "confirmed" } else { "unknown" };
        let frame = json!({
            "v": PROTOCOL_VERSION,
            "event": "command.result",
            "id": req_id,
            "home": home_id.as_str(),
            "channel": ch_id.as_str(),
            "status": status,
            "value": value,
            "revision": revision,
        });
        self.publish_event(frame.clone());
        Ok(frame)
    }

    fn publish_event(&mut self, mut payload: Value) {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("cursor".to_owned(), json!(seq));
            obj.insert("instance_id".to_owned(), json!(self.instance_id));
        }
        if self.ring.len() == self.ring_capacity {
            self.ring.pop_front();
        }
        self.ring.push_back(BufferedEvent {
            seq,
            payload: payload.clone(),
        });
        // Never block device processing for slow clients: drop lagged senders immediately.
        self.subscribers
            .retain(|tx| match tx.try_send(payload.clone()) {
                Ok(()) => true,
                Err(TrySendError::Full(_) | TrySendError::Closed(_)) => false,
            });
    }

    fn resolve_home(&self, raw: Option<&str>, req_id: &str) -> Result<HomeId, Value> {
        let Some(query) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            if self.homes.len() == 1
                && let Some(only) = self.homes.keys().next()
            {
                return Ok(only.clone());
            }
            return Err(error_frame(
                Some(req_id),
                ErrorCode::InvalidValue,
                "explicit home selection required",
            ));
        };
        if let Some(id) = self.homes.keys().find(|id| id.as_str() == query) {
            return Ok(id.clone());
        }
        let matches: Vec<&HomeId> = self
            .homes
            .iter()
            .filter(|(_, h)| h.name().as_str().eq_ignore_ascii_case(query))
            .map(|(id, _)| id)
            .collect();
        match matches.as_slice() {
            [single] => Ok((*single).clone()),
            [] => Err(error_frame(
                Some(req_id),
                ErrorCode::NotFound,
                format!("home {query:?} not found"),
            )),
            _ => Err(error_frame(
                Some(req_id),
                ErrorCode::AmbiguousName,
                format!("home display name {query:?} is ambiguous; use an explicit home ID"),
            )),
        }
    }

    fn resolve_device(&self, query: &str) -> Result<DeviceId, (ErrorCode, String)> {
        if let Some(id) = self.device_homes.keys().find(|id| id.as_str() == query) {
            return Ok(id.clone());
        }
        let matches: Vec<DeviceId> = self
            .device_homes
            .keys()
            .filter(|id| {
                self.adapter
                    .device(id)
                    .is_some_and(|d| d.name().as_str().eq_ignore_ascii_case(query))
            })
            .cloned()
            .collect();
        match matches.as_slice() {
            [single] => Ok(single.clone()),
            [] => Err((ErrorCode::NotFound, format!("device {query:?} not found"))),
            _ => Err((
                ErrorCode::AmbiguousName,
                format!("device display name {query:?} is ambiguous"),
            )),
        }
    }

    fn resolve_channel(
        &self,
        home_id: &HomeId,
        query: &str,
    ) -> Result<(DeviceId, ChannelId), (ErrorCode, String)> {
        let mut by_name = Vec::new();
        for (dev_id, dev_home) in &self.device_homes {
            if dev_home != home_id {
                continue;
            }
            let Some(dev) = self.adapter.device(dev_id) else {
                continue;
            };
            for ch in dev.channels() {
                if ch.id().as_str() == query {
                    return Ok((dev_id.clone(), ch.id().clone()));
                }
                if ch.name().as_str().eq_ignore_ascii_case(query) {
                    by_name.push((dev_id.clone(), ch.id().clone()));
                }
            }
        }
        match by_name.as_slice() {
            [single] => Ok(single.clone()),
            [] => Err((ErrorCode::NotFound, format!("channel {query:?} not found"))),
            _ => Err((
                ErrorCode::AmbiguousName,
                format!("channel display name {query:?} is ambiguous"),
            )),
        }
    }

    fn resolve_group(
        &self,
        home_id: &HomeId,
        query: &str,
    ) -> Result<GroupEntry, (ErrorCode, String)> {
        if let Some(g) = self.groups.get(&(home_id.clone(), query.to_owned())) {
            return Ok(g.clone());
        }
        let matches: Vec<&GroupEntry> = self
            .groups
            .iter()
            .filter(|((h, _), g)| h == home_id && g.name.eq_ignore_ascii_case(query))
            .map(|(_, g)| g)
            .collect();
        match matches.as_slice() {
            [single] => Ok((*single).clone()),
            [] => Err((ErrorCode::NotFound, format!("group {query:?} not found"))),
            _ => Err((
                ErrorCode::AmbiguousName,
                format!("group display name {query:?} is ambiguous"),
            )),
        }
    }

    fn snapshot_channels(&self, home_id: &HomeId) -> Vec<Value> {
        let mut out = Vec::new();
        for (dev_id, dev_home) in &self.device_homes {
            if dev_home != home_id {
                continue;
            }
            let Some(dev) = self.adapter.device(dev_id) else {
                continue;
            };
            for ch in dev.channels() {
                out.push(json!({
                    "device": dev.id().as_str(),
                    "channel": ch.id().as_str(),
                    "name": ch.name().as_str(),
                    "kind": ch.kind(),
                    "writable": ch.is_writable(),
                    "state": dev.state(),
                    "observed": ch.observed(),
                }));
            }
        }
        out
    }
}

fn map_adapter_error(err: AdapterError) -> (ErrorCode, String) {
    let code = match &err {
        AdapterError::UnknownDevice(_) | AdapterError::UnknownChannel { .. } => ErrorCode::NotFound,
        AdapterError::Offline(_) | AdapterError::Connecting(_) | AdapterError::Locked(_) => {
            ErrorCode::Offline
        }
        AdapterError::Unsupported(_)
        | AdapterError::ReadOnlyChannel { .. }
        | AdapterError::UnverifiedMapping { .. } => ErrorCode::Unsupported,
        AdapterError::InvalidValue { .. } => ErrorCode::InvalidValue,
        AdapterError::QueueFull { .. } => ErrorCode::Busy,
    };
    (code, err.to_string())
}

fn build_hall_device(home_id: &HomeId) -> Result<Device, String> {
    let obs = |on: bool, rev: u64| {
        Some(ObservedState {
            value: PropertyValue::Bool(on),
            source: ObservationSource::Lan,
            revision: rev,
            observed_ms: fixtures::FIXTURE_EPOCH_MS,
        })
    };
    let channels = vec![
        Channel::new(
            ChannelId::new("ch_porch").map_err(|e| e.to_string())?,
            DisplayName::new("Porch Light").map_err(|e| e.to_string())?,
            ChannelKind::Switch,
            Some(141),
            true,
            obs(true, 54),
        )
        .map_err(|e| e.to_string())?,
        Channel::new(
            ChannelId::new("ch_hall_1").map_err(|e| e.to_string())?,
            DisplayName::new("Hall Main").map_err(|e| e.to_string())?,
            ChannelKind::Switch,
            Some(1),
            true,
            obs(false, 1),
        )
        .map_err(|e| e.to_string())?,
        Channel::new(
            ChannelId::new("ch_hall_timer_7").map_err(|e| e.to_string())?,
            DisplayName::new("Timer DP 7").map_err(|e| e.to_string())?,
            ChannelKind::Unknown,
            Some(7),
            false,
            None,
        )
        .map_err(|e| e.to_string())?,
        Channel::new(
            ChannelId::new("ch_hall_master").map_err(|e| e.to_string())?,
            DisplayName::new("Master Switch").map_err(|e| e.to_string())?,
            ChannelKind::MasterSwitch,
            Some(13),
            false,
            None,
        )
        .map_err(|e| e.to_string())?,
    ];
    Device::new(
        DeviceId::new("dev_hall").map_err(|e| e.to_string())?,
        home_id.clone(),
        "syn_vendor_hall_0001".to_owned(),
        Some("syn_product_8ch".to_owned()),
        DisplayName::new("Hall Module").map_err(|e| e.to_string())?,
        ConnectionState::Online,
        channels,
    )
    .map_err(|e| e.to_string())
}

fn build_relocated_device(device: Device, home_id: &HomeId) -> Result<Device, String> {
    Device::new(
        device.id().clone(),
        home_id.clone(),
        device.vendor_id().to_owned(),
        device.product_id().map(str::to_owned),
        device.name().clone(),
        device.state(),
        device.channels().to_vec(),
    )
    .map_err(|e| e.to_string())
}
