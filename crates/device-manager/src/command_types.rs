//! State, command, event-stream, and substitution-boundary types.

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use tuya_domain::{
    ChannelId, ChannelKind, DeviceId, HomeId, ObservationSource, PropertyValue, RequestId, UserId,
};

/// Terminal or active status of a state-changing command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandStatus {
    Pending,
    Confirmed,
    Failed,
    Unknown,
    Cancelled,
}

/// Pending command intent kept strictly separate from observed device state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingIntent {
    pub home_id: HomeId,
    pub actor_id: UserId,
    pub request_id: RequestId,
    pub channel_id: ChannelId,
    pub desired: PropertyValue,
    pub dispatched_via: ObservationSource,
    pub dispatched_ms: u64,
    pub deadline_ms: u64,
    pub queried_once: bool,
}

/// Authoritative per-channel state keeping observation and intent distinct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelState {
    pub home_id: HomeId,
    pub device_id: DeviceId,
    pub kind: ChannelKind,
    pub lan_verified: bool,
    pub cloud_verified: bool,
    pub int_range: Option<(i64, i64)>,
    pub observed_value: Option<PropertyValue>,
    pub observed_ms: Option<u64>,
    pub source: Option<ObservationSource>,
    pub revision: u64,
    pub pending: Option<PendingIntent>,
}

/// Incoming absolute write request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteCommand {
    pub home_id: HomeId,
    pub actor_id: UserId,
    pub request_id: RequestId,
    pub device_id: DeviceId,
    pub channel_id: ChannelId,
    pub desired: PropertyValue,
    pub expected_revision: Option<u64>,
}

/// Persisted command payload used for idempotent deduplication and conflict checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRecord {
    pub home_id: HomeId,
    pub actor_id: UserId,
    pub request_id: RequestId,
    pub channel_id: ChannelId,
    pub expected_revision: Option<u64>,
    pub desired: PropertyValue,
    pub status: CommandStatus,
    pub created_ms: u64,
    pub finished_ms: Option<u64>,
}

impl CommandRecord {
    /// Return whether a repeated request matches the original payload.
    pub fn matches_request(&self, cmd: &WriteCommand) -> bool {
        self.channel_id == cmd.channel_id
            && self.expected_revision == cmd.expected_revision
            && self.desired == cmd.desired
    }
}

/// Outcome of submitting a write command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitOutcome {
    Accepted {
        request_id: RequestId,
    },
    Deduplicated {
        request_id: RequestId,
        status: CommandStatus,
    },
}

/// Incoming observation report (partial, physical, snapshot, or confirmation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationReport {
    pub device_id: DeviceId,
    pub channel_id: ChannelId,
    pub value: PropertyValue,
    pub source: ObservationSource,
    pub observed_ms: u64,
}

/// Errors produced when validating, queuing, persisting, or dispatching commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    Forbidden,
    UnknownDevice(DeviceId),
    UnknownChannel(ChannelId),
    ReadOnly,
    UnverifiedMapping,
    InvalidValue(String),
    RevisionConflict { expected: u64, actual: u64 },
    RequestIdConflict(RequestId),
    Busy { device_id: DeviceId, limit: usize },
    Offline(DeviceId),
    Persistence(String),
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Forbidden => f.write_str("actor is not authorized to control this channel"),
            Self::UnknownDevice(id) => write!(f, "unknown device {id}"),
            Self::UnknownChannel(id) => write!(f, "unknown channel {id}"),
            Self::ReadOnly => f.write_str("channel is read-only"),
            Self::UnverifiedMapping => f.write_str("channel lacks a verified write mapping"),
            Self::InvalidValue(msg) => write!(f, "invalid value: {msg}"),
            Self::RevisionConflict { expected, actual } => {
                write!(f, "stale revision: expected {expected}, actual {actual}")
            }
            Self::RequestIdConflict(id) => {
                write!(
                    f,
                    "request id {id} was already used with a different payload"
                )
            }
            Self::Busy { device_id, limit } => {
                write!(
                    f,
                    "device {device_id} command queue is full (limit {limit})"
                )
            }
            Self::Offline(id) => write!(f, "device {id} is offline"),
            Self::Persistence(msg) => write!(f, "command persistence failed: {msg}"),
        }
    }
}

impl Error for CommandError {}

/// Durable command and observation persistence boundary.
pub trait CommandStore {
    fn may_control(
        &self,
        home_id: &HomeId,
        actor_id: &UserId,
        channel_id: &ChannelId,
        now_ms: u64,
    ) -> Result<bool, CommandError>;
    fn get_command(
        &self,
        home_id: &HomeId,
        actor_id: &UserId,
        request_id: &RequestId,
    ) -> Result<Option<CommandRecord>, CommandError>;
    fn insert_pending(&mut self, record: &CommandRecord) -> Result<(), CommandError>;
    fn finish_command(
        &mut self,
        home_id: &HomeId,
        actor_id: &UserId,
        request_id: &RequestId,
        status: CommandStatus,
        finished_ms: u64,
    ) -> Result<(), CommandError>;
    fn upsert_observation(
        &mut self,
        home_id: &HomeId,
        channel_id: &ChannelId,
        value: &PropertyValue,
        source: ObservationSource,
        revision: u64,
        observed_ms: u64,
    ) -> Result<(), CommandError>;
    fn recover_interrupted_pending(
        &mut self,
        now_ms: u64,
    ) -> Result<Vec<CommandRecord>, CommandError>;
}

/// Transport boundary for dispatching writes and read-only status queries.
pub trait CommandTransport {
    fn lan_available(&self, device_id: &DeviceId) -> bool;
    fn cloud_available(&self, device_id: &DeviceId) -> bool;
    fn send_write(
        &mut self,
        source: ObservationSource,
        device_id: &DeviceId,
        channel_id: &ChannelId,
        value: &PropertyValue,
    ) -> Result<(), CommandError>;
    fn query_status(
        &mut self,
        source: ObservationSource,
        device_id: &DeviceId,
        channel_id: &ChannelId,
    ) -> Result<(), CommandError>;
}

/// Published event for UI/IPC subscribers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateEvent {
    Observed {
        channel_id: ChannelId,
        value: PropertyValue,
        source: ObservationSource,
        revision: u64,
        observed_ms: u64,
    },
    CommandResult {
        request_id: RequestId,
        channel_id: ChannelId,
        status: CommandStatus,
        revision: u64,
    },
}

/// Sequenced event returned by [`EventHub`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequencedEvent {
    pub seq: u64,
    pub event: StateEvent,
}

/// Result of polling a subscriber cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollEvents {
    Events {
        next_cursor: u64,
        events: Vec<SequencedEvent>,
    },
    ResyncRequired {
        cursor: u64,
        snapshot: Vec<(ChannelId, ChannelState)>,
    },
}

/// Bounded event ring buffer forcing fresh snapshots when a slow subscriber falls behind.
pub struct EventHub {
    capacity: usize,
    next_seq: u64,
    ring: VecDeque<SequencedEvent>,
}

impl EventHub {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            next_seq: 1,
            ring: VecDeque::with_capacity(capacity.max(1)),
        }
    }

    pub fn cursor(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    pub fn publish(&mut self, event: StateEvent) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        if self.ring.len() == self.capacity {
            self.ring.pop_front();
        }
        self.ring.push_back(SequencedEvent { seq, event });
        seq
    }

    pub fn poll(
        &self,
        since_cursor: u64,
        snapshot_fn: impl FnOnce() -> Vec<(ChannelId, ChannelState)>,
    ) -> PollEvents {
        let oldest = self.ring.front().map_or(self.next_seq, |ev| ev.seq);
        if since_cursor.saturating_add(1) < oldest {
            return PollEvents::ResyncRequired {
                cursor: self.cursor(),
                snapshot: snapshot_fn(),
            };
        }
        let events: Vec<SequencedEvent> = self
            .ring
            .iter()
            .filter(|ev| ev.seq > since_cursor)
            .cloned()
            .collect();
        PollEvents::Events {
            next_cursor: self.cursor(),
            events,
        }
    }
}
