//! Shared discovery, single connection owner per module, and bounded reconnection.

pub mod manager;
pub mod reconnect;

pub use manager::{
    AddressUpdateOutcome, AuthError, DeviceAuthenticator, DeviceManager, DiscoveryHint,
    ManagerError, ModuleConnection, SharedDiscovery,
};
pub use reconnect::{ReconnectDecision, ReconnectPolicy, ReconnectTracker};
