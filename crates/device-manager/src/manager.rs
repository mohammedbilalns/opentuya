//! Shared discovery cache, single connection owner per module, and authenticated address updates.

use crate::reconnect::{ReconnectDecision, ReconnectPolicy, ReconnectTracker, seed_from_str};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use tuya_domain::{Clock, ConnectionState, DeviceId};

/// Unauthenticated LAN discovery announcement shared across all managed modules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryHint {
    pub vendor_id: String,
    pub addr: String,
    pub protocol: Option<String>,
    pub seen_ms: u64,
}

/// Shared discovery table updated once and consulted by all enrolled modules.
#[derive(Debug, Default)]
pub struct SharedDiscovery {
    hints: BTreeMap<String, DiscoveryHint>,
}

impl SharedDiscovery {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the latest unauthenticated hint for `vendor_id`.
    pub fn record(&mut self, hint: DiscoveryHint) {
        self.hints.insert(hint.vendor_id.clone(), hint);
    }

    pub fn get(&self, vendor_id: &str) -> Option<&DiscoveryHint> {
        self.hints.get(vendor_id)
    }

    pub fn len(&self) -> usize {
        self.hints.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hints.is_empty()
    }
}

/// Authentication failure when verifying a discovered or reconnecting device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    Locked,
    InvalidIdentity,
    Unreachable,
    Timeout,
}

/// Substitution boundary for authenticating a device endpoint before trusting it.
pub trait DeviceAuthenticator {
    fn authenticate(
        &mut self,
        device_id: &DeviceId,
        vendor_id: &str,
        candidate_addr: &str,
    ) -> Result<(), AuthError>;
}

/// Outcome of handling a discovery hint against an enrolled module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressUpdateOutcome {
    UnmatchedHint,
    Unchanged {
        device_id: DeviceId,
    },
    UpdatedAuthenticated {
        device_id: DeviceId,
        old_addr: Option<String>,
        new_addr: String,
    },
    RejectedKeepStored {
        device_id: DeviceId,
        stored_addr: Option<String>,
        reason: AuthError,
    },
}

/// Errors produced by [`DeviceManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerError {
    DuplicateOwner(DeviceId),
    UnknownDevice(DeviceId),
}

impl fmt::Display for ManagerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateOwner(id) => {
                write!(f, "module {id} already has an active connection owner")
            }
            Self::UnknownDevice(id) => write!(f, "unknown managed device {id}"),
        }
    }
}

impl Error for ManagerError {}

/// Single connection-owner state tracked for one physical module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleConnection {
    pub device_id: DeviceId,
    pub vendor_id: String,
    pub stored_addr: Option<String>,
    pub state: ConnectionState,
    pub tracker: ReconnectTracker,
    pub last_success_ms: Option<u64>,
}

/// Owns shared discovery and enforces one connection owner per physical module.
pub struct DeviceManager {
    discovery: SharedDiscovery,
    modules: BTreeMap<DeviceId, ModuleConnection>,
    vendor_index: BTreeMap<String, DeviceId>,
    policy: ReconnectPolicy,
}

impl DeviceManager {
    pub fn new(policy: ReconnectPolicy) -> Self {
        Self {
            discovery: SharedDiscovery::new(),
            modules: BTreeMap::new(),
            vendor_index: BTreeMap::new(),
            policy,
        }
    }

    pub fn discovery(&self) -> &SharedDiscovery {
        &self.discovery
    }

    /// Register a single connection owner for `device_id`.
    pub fn register_module(
        &mut self,
        device_id: DeviceId,
        vendor_id: String,
        stored_addr: Option<String>,
        initial_state: ConnectionState,
    ) -> Result<(), ManagerError> {
        if self.modules.contains_key(&device_id) {
            return Err(ManagerError::DuplicateOwner(device_id));
        }
        let seed = seed_from_str(device_id.as_str());
        self.vendor_index
            .insert(vendor_id.clone(), device_id.clone());
        self.modules.insert(
            device_id.clone(),
            ModuleConnection {
                device_id,
                vendor_id,
                stored_addr,
                state: initial_state,
                tracker: ReconnectTracker::new(self.policy, seed),
                last_success_ms: None,
            },
        );
        Ok(())
    }

    pub fn module(&self, device_id: &DeviceId) -> Option<&ModuleConnection> {
        self.modules.get(device_id)
    }

    /// Feed one discovery hint into the shared cache and authenticate before updating address.
    pub fn process_discovery_hint(
        &mut self,
        hint: DiscoveryHint,
        clock: &dyn Clock,
        auth: &mut dyn DeviceAuthenticator,
    ) -> AddressUpdateOutcome {
        let vendor_id = hint.vendor_id.clone();
        let candidate_addr = hint.addr.clone();
        self.discovery.record(hint);

        let Some(device_id) = self.vendor_index.get(&vendor_id).cloned() else {
            return AddressUpdateOutcome::UnmatchedHint;
        };
        let Some(module) = self.modules.get_mut(&device_id) else {
            return AddressUpdateOutcome::UnmatchedHint;
        };
        if module.state == ConnectionState::Unsupported {
            return AddressUpdateOutcome::Unchanged { device_id };
        }
        if module.stored_addr.as_deref() == Some(candidate_addr.as_str()) {
            return AddressUpdateOutcome::Unchanged { device_id };
        }

        match auth.authenticate(&device_id, &module.vendor_id, &candidate_addr) {
            Ok(()) => {
                let old_addr = module.stored_addr.replace(candidate_addr.clone());
                module.state = ConnectionState::Online;
                module.last_success_ms = Some(clock.now_ms());
                module.tracker.reset();
                AddressUpdateOutcome::UpdatedAuthenticated {
                    device_id,
                    old_addr,
                    new_addr: candidate_addr,
                }
            }
            Err(AuthError::Locked) => {
                module.state = ConnectionState::Locked;
                AddressUpdateOutcome::RejectedKeepStored {
                    device_id,
                    stored_addr: module.stored_addr.clone(),
                    reason: AuthError::Locked,
                }
            }
            Err(reason) => AddressUpdateOutcome::RejectedKeepStored {
                device_id,
                stored_addr: module.stored_addr.clone(),
                reason,
            },
        }
    }

    /// Attempt to reconnect a module to its stored address with bounded backoff.
    pub fn attempt_reconnect(
        &mut self,
        device_id: &DeviceId,
        clock: &dyn Clock,
        auth: &mut dyn DeviceAuthenticator,
    ) -> Result<ReconnectDecision, ManagerError> {
        let now_ms = clock.now_ms();
        let module = self
            .modules
            .get_mut(device_id)
            .ok_or_else(|| ManagerError::UnknownDevice(device_id.clone()))?;
        if module.state == ConnectionState::Unsupported {
            return Ok(ReconnectDecision::Exhausted { attempts: 0 });
        }
        let Some(addr) = module.stored_addr.clone() else {
            module.state = ConnectionState::Offline;
            return Ok(module.tracker.record_failure(now_ms));
        };
        module.state = ConnectionState::Connecting;
        match auth.authenticate(&module.device_id, &module.vendor_id, &addr) {
            Ok(()) => {
                module.state = ConnectionState::Online;
                module.last_success_ms = Some(now_ms);
                module.tracker.reset();
                Ok(ReconnectDecision::RetryAt {
                    attempt: 0,
                    delay_ms: 0,
                    next_retry_ms: now_ms,
                })
            }
            Err(AuthError::Locked) => {
                module.state = ConnectionState::Locked;
                Ok(ReconnectDecision::Exhausted {
                    attempts: module.tracker.attempts(),
                })
            }
            Err(_) => {
                let decision = module.tracker.record_failure(now_ms);
                module.state = ConnectionState::Offline;
                Ok(decision)
            }
        }
    }

    /// Mark connected modules `Stale` when the host suspends.
    pub fn handle_suspend(&mut self) {
        for module in self.modules.values_mut() {
            if matches!(
                module.state,
                ConnectionState::Online | ConnectionState::Connecting
            ) {
                module.state = ConnectionState::Stale;
            }
        }
    }

    /// Reset backoff and transition stale/offline modules to `Connecting` on resume.
    pub fn handle_resume(&mut self, clock: &dyn Clock, auth: &mut dyn DeviceAuthenticator) {
        let ids: Vec<DeviceId> = self.modules.keys().cloned().collect();
        for id in ids {
            let should_reconnect = self.modules.get(&id).is_some_and(|m| {
                matches!(m.state, ConnectionState::Stale | ConnectionState::Offline)
            });
            if should_reconnect {
                if let Some(m) = self.modules.get_mut(&id) {
                    m.tracker.reset();
                }
                let _ = self.attempt_reconnect(&id, clock, auth);
            }
        }
    }
}
