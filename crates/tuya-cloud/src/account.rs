//! Per-account regional isolation, serialized token refresh, capabilities, and onboarding guards.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::sync::{Arc, Mutex};

/// Composite identity isolating provider, region, and account (e.g. India vs UAE).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountKey {
    pub provider: String,
    pub region: String,
    pub upstream_uid: String,
}

/// Runtime-supplied developer configuration (never baked into distributed binaries).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeveloperConfig {
    pub client_id_env: String,
    pub endpoint: String,
    pub qr_login_authorized: bool,
}

impl DeveloperConfig {
    pub fn ensure_qr_login_allowed(&self) -> Result<(), CloudError> {
        if !self.qr_login_authorized {
            return Err(CloudError::QrLoginUnauthorized);
        }
        Ok(())
    }
}

/// Cloud integration errors kept isolated from local LAN control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudError {
    QrLoginUnauthorized,
    AuthRevoked,
    QuotaExceeded { retry_after_ms: u64 },
    Outage(String),
    AmbiguousDeviceMatch(String),
    OwnerConfirmationRequired,
    CapabilityUnavailable(CloudCapability),
    RegionalRestriction(String),
    Storage(String),
}

impl fmt::Display for CloudError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QrLoginUnauthorized => f.write_str(
                "QR login is disabled until independent client authorization is confirmed",
            ),
            Self::AuthRevoked => f.write_str("provider authorization was revoked"),
            Self::QuotaExceeded { retry_after_ms } => {
                write!(f, "provider quota exceeded; retry after {retry_after_ms}ms")
            }
            Self::Outage(msg) => write!(f, "provider temporary outage: {msg}"),
            Self::AmbiguousDeviceMatch(id) => {
                write!(
                    f,
                    "ambiguous upstream match for device {id}; owner confirmation required"
                )
            }
            Self::OwnerConfirmationRequired => {
                f.write_str("explicit owner confirmation is required for ambiguous match")
            }
            Self::CapabilityUnavailable(cap) => {
                write!(f, "provider capability {cap:?} is unavailable or denied")
            }
            Self::RegionalRestriction(msg) => write!(f, "regional restriction: {msg}"),
            Self::Storage(msg) => write!(f, "cloud storage error: {msg}"),
        }
    }
}

impl Error for CloudError {}

/// Individually tracked cloud capabilities (defaulting to unavailable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CloudCapability {
    ListHomes,
    ReadState,
    Control,
    ListMembers,
    AddMember,
    EditMember,
    RemoveMember,
}

impl CloudCapability {
    pub const ALL: [Self; 7] = [
        Self::ListHomes,
        Self::ReadState,
        Self::Control,
        Self::ListMembers,
        Self::AddMember,
        Self::EditMember,
        Self::RemoveMember,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ListHomes => "list_homes",
            Self::ReadState => "read_state",
            Self::Control => "control",
            Self::ListMembers => "list_members",
            Self::AddMember => "add_member",
            Self::EditMember => "edit_member",
            Self::RemoveMember => "remove_member",
        }
    }
}

/// Verification result for one cloud capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityStatus {
    Supported,
    Denied,
    Untested,
    Unavailable,
}

impl CapabilityStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Denied => "denied",
            Self::Untested => "untested",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Per-account capability table defaulting every operation to `Unavailable`.
#[derive(Debug, Clone)]
pub struct CapabilityTable {
    entries: BTreeMap<CloudCapability, CapabilityStatus>,
}

impl Default for CapabilityTable {
    fn default() -> Self {
        let mut entries = BTreeMap::new();
        for cap in CloudCapability::ALL {
            entries.insert(cap, CapabilityStatus::Unavailable);
        }
        Self { entries }
    }
}

impl CapabilityTable {
    pub fn set(&mut self, cap: CloudCapability, status: CapabilityStatus) {
        self.entries.insert(cap, status);
    }

    pub fn get(&self, cap: CloudCapability) -> CapabilityStatus {
        self.entries
            .get(&cap)
            .copied()
            .unwrap_or(CapabilityStatus::Unavailable)
    }

    pub fn is_supported(&self, cap: CloudCapability) -> bool {
        self.get(cap) == CapabilityStatus::Supported
    }
}

/// Redacted token holder scoped to one provider/region/account.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountTokens {
    access_token: String,
    pub generation: u64,
    pub expires_ms: u64,
}

impl AccountTokens {
    pub fn new(access_token: String, generation: u64, expires_ms: u64) -> Self {
        Self {
            access_token,
            generation,
            expires_ms,
        }
    }

    pub fn matches_generation(&self, generation: u64) -> bool {
        self.generation == generation
    }
}

impl fmt::Debug for AccountTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountTokens")
            .field("access_token", &"[REDACTED]")
            .field("generation", &self.generation)
            .field("expires_ms", &self.expires_ms)
            .finish()
    }
}

type AccountSlot = (Arc<Mutex<()>>, Option<AccountTokens>);

/// Isolated per-account token store with serialized per-account refresh.
#[derive(Default)]
pub struct AccountTokenRegistry {
    slots: Mutex<BTreeMap<AccountKey, AccountSlot>>,
}

impl AccountTokenRegistry {
    pub fn put(&self, key: AccountKey, tokens: AccountTokens) {
        if let Ok(mut guard) = self.slots.lock() {
            let entry = guard
                .entry(key)
                .or_insert_with(|| (Arc::new(Mutex::new(())), None));
            entry.1 = Some(tokens);
        }
    }

    pub fn get(&self, key: &AccountKey) -> Option<AccountTokens> {
        self.slots
            .lock()
            .ok()
            .and_then(|g| g.get(key).and_then(|(_, tok)| tok.clone()))
    }

    pub fn remove_account(&self, key: &AccountKey) -> bool {
        self.slots
            .lock()
            .ok()
            .is_some_and(|mut g| g.remove(key).is_some())
    }

    /// Serialize token refresh per account so concurrent callers refresh once.
    pub fn refresh_if_expired<F>(
        &self,
        key: &AccountKey,
        now_ms: u64,
        refresh: F,
    ) -> Result<AccountTokens, CloudError>
    where
        F: FnOnce(Option<&AccountTokens>) -> Result<AccountTokens, CloudError>,
    {
        let lock = {
            let mut guard = self
                .slots
                .lock()
                .map_err(|_| CloudError::Outage("token store poisoned".to_owned()))?;
            let entry = guard
                .entry(key.clone())
                .or_insert_with(|| (Arc::new(Mutex::new(())), None));
            Arc::clone(&entry.0)
        };
        let _account_guard = lock
            .lock()
            .map_err(|_| CloudError::Outage("account refresh lock poisoned".to_owned()))?;
        let current = self.get(key);
        if let Some(ref tok) = current
            && now_ms < tok.expires_ms
        {
            return Ok(tok.clone());
        }
        let next = refresh(current.as_ref())?;
        self.put(key.clone(), next.clone());
        Ok(next)
    }
}
