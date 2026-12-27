//! Shared discovery, single connection owner, bounded reconnection, and command engine.

pub mod command_types;
pub mod engine;
pub mod groups;
pub mod manager;
pub mod reconnect;
pub mod scheduler;

pub use command_types::{
    ChannelState, CommandError, CommandRecord, CommandStatus, CommandStore, CommandTransport,
    EventHub, ObservationReport, PendingIntent, PollEvents, SequencedEvent, StateEvent,
    SubmitOutcome, WriteCommand,
};
pub use engine::{CommandEngine, EngineConfig};
pub use groups::{
    BulkChannelResult, BulkChannelStatus, BulkError, BulkExecutor, BulkReport,
    build_reviewed_retry, dedupe_targets, execute_bulk_command, suggest_safe_group_targets,
};
pub use manager::{
    AddressUpdateOutcome, AuthError, DeviceAuthenticator, DeviceManager, DiscoveryHint,
    ManagerError, ModuleConnection, SharedDiscovery,
};
pub use reconnect::{ReconnectDecision, ReconnectPolicy, ReconnectTracker};
pub use scheduler::{DevicePermit, DeviceScheduler};
