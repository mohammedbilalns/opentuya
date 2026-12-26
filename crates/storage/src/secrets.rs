//! OS secret store abstraction backed by Secret Service with no plaintext fallback.

use crate::error::StorageError;
use std::fmt;
use tuya_domain::{DeviceId, HomeId};

/// Service namespace stored in the OS credential store.
pub const KEYRING_SERVICE: &str = "dev.opentuya.tuyad";

/// User-facing retry guidance when the keyring is locked or unavailable.
pub const UNLOCK_RETRY_ACTION: &str =
    "unlock the OS keyring and retry; plaintext fallback is disabled";

/// Sensitive device local key wrapper that redacts itself in `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalKey(String);

impl LocalKey {
    /// Wrap a validated non-empty local key string.
    pub fn new(raw: String) -> Option<Self> {
        if raw.is_empty() || raw.chars().any(char::is_control) {
            return None;
        }
        Some(Self(raw))
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    /// Return raw key bytes strictly for authenticating a local device transport.
    /// Never log, display, or serialize the returned bytes.
    pub fn transport_bytes(&self) -> Vec<u8> {
        self.0.as_bytes().to_vec()
    }
}

impl fmt::Debug for LocalKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LocalKey([REDACTED])")
    }
}

/// Opaque reference persisted in SQLite (`devices.key_ref`) instead of raw secrets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretRef(String);

impl SecretRef {
    /// Build a versioned reference scoped to one home and device.
    pub fn for_device(home_id: &HomeId, device_id: &DeviceId, generation: u32) -> Self {
        Self(format!(
            "keyring:{KEYRING_SERVICE}/home/{home_id}/dev/{device_id}/v{generation}"
        ))
    }

    /// Wrap an existing reference loaded from SQLite.
    pub fn from_stored(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// Return the next generation reference for safe key rotation.
    pub fn next_generation(&self, home_id: &HomeId, device_id: &DeviceId) -> Self {
        let next = self
            .0
            .rsplit_once("/v")
            .and_then(|(_, n)| n.parse::<u32>().ok())
            .map_or(2, |n| n.saturating_add(1));
        Self::for_device(home_id, device_id, next)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Current accessibility state of the credential store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringState {
    Available,
    Locked {
        retry_action: &'static str,
    },
    Unavailable {
        reason: String,
        retry_action: &'static str,
    },
}

/// Errors produced by a [`SecretStore`] backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretStoreError {
    Locked {
        retry_action: &'static str,
    },
    Unavailable {
        message: String,
        retry_action: &'static str,
    },
    Failed {
        message: String,
    },
}

impl From<SecretStoreError> for StorageError {
    fn from(err: SecretStoreError) -> Self {
        match err {
            SecretStoreError::Locked { retry_action } => Self::KeyringLocked { retry_action },
            SecretStoreError::Unavailable {
                message,
                retry_action,
            } => Self::KeyringUnavailable {
                message,
                retry_action,
            },
            SecretStoreError::Failed { message } => Self::SecretStoreFailed { message },
        }
    }
}

/// Substitution boundary for OS credential storage (Secret Service or test fake).
pub trait SecretStore: Send + Sync {
    fn state(&self) -> KeyringState;
    fn put(&self, key_ref: &SecretRef, secret: &LocalKey) -> Result<(), SecretStoreError>;
    fn get(&self, key_ref: &SecretRef) -> Result<Option<LocalKey>, SecretStoreError>;
    fn delete(&self, key_ref: &SecretRef) -> Result<(), SecretStoreError>;
}

/// Linux Secret Service backend via `keyring` (pure-Rust D-Bus via `zbus`).
#[derive(Debug, Default, Clone, Copy)]
pub struct OsSecretStore;

impl OsSecretStore {
    fn entry(key_ref: &SecretRef) -> Result<keyring::Entry, SecretStoreError> {
        keyring::Entry::new(KEYRING_SERVICE, key_ref.as_str()).map_err(map_keyring_error)
    }
}

impl SecretStore for OsSecretStore {
    fn state(&self) -> KeyringState {
        let probe = SecretRef::from_stored("keyring:health-probe");
        match Self::entry(&probe).and_then(|entry| match entry.get_password() {
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(map_keyring_error(err)),
        }) {
            Ok(()) => KeyringState::Available,
            Err(SecretStoreError::Locked { retry_action }) => KeyringState::Locked { retry_action },
            Err(SecretStoreError::Unavailable {
                message,
                retry_action,
            }) => KeyringState::Unavailable {
                reason: message,
                retry_action,
            },
            Err(SecretStoreError::Failed { message }) => KeyringState::Unavailable {
                reason: message,
                retry_action: UNLOCK_RETRY_ACTION,
            },
        }
    }

    fn put(&self, key_ref: &SecretRef, secret: &LocalKey) -> Result<(), SecretStoreError> {
        let entry = Self::entry(key_ref)?;
        entry
            .set_password(secret.expose())
            .map_err(map_keyring_error)
    }

    fn get(&self, key_ref: &SecretRef) -> Result<Option<LocalKey>, SecretStoreError> {
        let entry = Self::entry(key_ref)?;
        match entry.get_password() {
            Ok(raw) => Ok(LocalKey::new(raw)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(map_keyring_error(err)),
        }
    }

    fn delete(&self, key_ref: &SecretRef) -> Result<(), SecretStoreError> {
        let entry = Self::entry(key_ref)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(map_keyring_error(err)),
        }
    }
}

fn map_keyring_error(err: keyring::Error) -> SecretStoreError {
    match err {
        keyring::Error::NoStorageAccess(inner) => {
            let msg = inner.to_string();
            let lowered = msg.to_ascii_lowercase();
            if lowered.contains("lock")
                || lowered.contains("denied")
                || lowered.contains("dismiss")
                || lowered.contains("access")
            {
                SecretStoreError::Locked {
                    retry_action: UNLOCK_RETRY_ACTION,
                }
            } else {
                SecretStoreError::Unavailable {
                    message: msg,
                    retry_action: UNLOCK_RETRY_ACTION,
                }
            }
        }
        other => SecretStoreError::Failed {
            message: other.to_string(),
        },
    }
}
