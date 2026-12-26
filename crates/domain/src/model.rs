//! Core domain entities for homes, users, devices, channels, and state.

use crate::id::{ChannelId, DeviceId, DisplayName, HomeId, UserId};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::error::Error;
use std::fmt;

/// Error returned when constructing an entity that violates domain invariants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainError {
    /// A channel claims LAN verification without a mapped data point.
    VerifiedWithoutLanDp { channel_id: ChannelId },
    /// An unknown property cannot be marked verified for writes.
    UnknownMarkedVerified { channel_id: ChannelId },
    /// A channel claims cloud verification without a mapped cloud code.
    VerifiedWithoutCloudCode { channel_id: ChannelId },
    /// A cloud code must not be empty or whitespace-only.
    InvalidCloudCode { channel_id: ChannelId },
    /// Two channels on the same device share an identical channel ID.
    DuplicateChannelId {
        device_id: DeviceId,
        channel_id: ChannelId,
    },
    /// Two channels on the same device map to the same LAN data point.
    DuplicateLanDp { device_id: DeviceId, dp: u16 },
    /// A LAN data point must be strictly positive (matching the DB constraint).
    InvalidLanDp { channel_id: ChannelId },
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VerifiedWithoutLanDp { channel_id } => {
                write!(
                    f,
                    "channel {channel_id} cannot be verified without a LAN DP"
                )
            }
            Self::UnknownMarkedVerified { channel_id } => {
                write!(
                    f,
                    "unknown channel {channel_id} must remain unverified and read-only"
                )
            }
            Self::VerifiedWithoutCloudCode { channel_id } => {
                write!(
                    f,
                    "channel {channel_id} cannot be cloud-verified without a cloud code"
                )
            }
            Self::InvalidCloudCode { channel_id } => {
                write!(f, "channel {channel_id} has an empty cloud code")
            }
            Self::DuplicateChannelId {
                device_id,
                channel_id,
            } => {
                write!(f, "device {device_id} has duplicate channel {channel_id}")
            }
            Self::DuplicateLanDp { device_id, dp } => {
                write!(f, "device {device_id} has duplicate LAN DP {dp}")
            }
            Self::InvalidLanDp { channel_id } => {
                write!(f, "channel {channel_id} has invalid LAN DP 0")
            }
        }
    }
}

impl Error for DomainError {}

/// Household user identity with an editable display name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    id: UserId,
    name: DisplayName,
}

impl User {
    pub fn new(id: UserId, name: DisplayName) -> Self {
        Self { id, name }
    }

    pub fn id(&self) -> &UserId {
        &self.id
    }

    pub fn name(&self) -> &DisplayName {
        &self.name
    }

    pub fn rename(&mut self, name: DisplayName) {
        self.name = name;
    }
}

/// Home boundary with an editable display name and immutable ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Home {
    id: HomeId,
    name: DisplayName,
    owner_id: UserId,
}

impl Home {
    pub fn new(id: HomeId, name: DisplayName, owner_id: UserId) -> Self {
        Self { id, name, owner_id }
    }

    pub fn id(&self) -> &HomeId {
        &self.id
    }

    pub fn name(&self) -> &DisplayName {
        &self.name
    }

    pub fn owner_id(&self) -> &UserId {
        &self.owner_id
    }

    pub fn rename(&mut self, name: DisplayName) {
        self.name = name;
    }
}

/// Reachability and support state of a physical module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Locked,
    Connecting,
    Online,
    Stale,
    Offline,
    Unsupported,
}

/// Kind of function exposed by a device property.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Switch,
    /// Separate master capability; never counted as an individual channel.
    MasterSwitch,
    /// Unclassified or timer property; always kept read-only.
    Unknown,
}

/// Typed property value observed from or requested for a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum PropertyValue {
    Bool(bool),
    Integer(i64),
    Text(String),
}

/// Origin of an observed device report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationSource {
    Lan,
    Cloud,
}

/// Last confirmed observation reported by a device (separate from pending intent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedState {
    pub value: PropertyValue,
    pub source: ObservationSource,
    pub revision: u64,
    pub observed_ms: u64,
}

/// Single addressable function on a physical module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    id: ChannelId,
    name: DisplayName,
    kind: ChannelKind,
    lan_dp: Option<u16>,
    #[serde(default)]
    cloud_code: Option<String>,
    lan_verified: bool,
    #[serde(default)]
    cloud_verified: bool,
    observed: Option<ObservedState>,
}

impl Channel {
    /// Construct a validated channel.
    ///
    /// Enforces that `lan_dp` is nonzero, verified channels have a LAN DP, and
    /// `Unknown` properties are never marked verified.
    pub fn new(
        id: ChannelId,
        name: DisplayName,
        kind: ChannelKind,
        lan_dp: Option<u16>,
        lan_verified: bool,
        observed: Option<ObservedState>,
    ) -> Result<Self, DomainError> {
        if lan_dp == Some(0) {
            return Err(DomainError::InvalidLanDp { channel_id: id });
        }
        if lan_verified && lan_dp.is_none() {
            return Err(DomainError::VerifiedWithoutLanDp { channel_id: id });
        }
        if lan_verified && kind == ChannelKind::Unknown {
            return Err(DomainError::UnknownMarkedVerified { channel_id: id });
        }
        Ok(Self {
            id,
            name,
            kind,
            lan_dp,
            cloud_code: None,
            lan_verified,
            cloud_verified: false,
            observed,
        })
    }

    /// Attach an optional cloud property code and independent verification flag.
    pub fn with_cloud_mapping(
        mut self,
        code: String,
        cloud_verified: bool,
    ) -> Result<Self, DomainError> {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Err(DomainError::InvalidCloudCode {
                channel_id: self.id,
            });
        }
        if cloud_verified && self.kind == ChannelKind::Unknown {
            return Err(DomainError::UnknownMarkedVerified {
                channel_id: self.id,
            });
        }
        self.cloud_code = Some(trimmed.to_owned());
        self.cloud_verified = cloud_verified;
        Ok(self)
    }

    pub fn id(&self) -> &ChannelId {
        &self.id
    }

    pub fn name(&self) -> &DisplayName {
        &self.name
    }

    pub fn rename(&mut self, name: DisplayName) {
        self.name = name;
    }

    pub fn kind(&self) -> ChannelKind {
        self.kind
    }

    pub fn lan_dp(&self) -> Option<u16> {
        self.lan_dp
    }

    pub fn cloud_code(&self) -> Option<&str> {
        self.cloud_code.as_deref()
    }

    pub fn lan_verified(&self) -> bool {
        self.lan_verified
    }

    pub fn cloud_verified(&self) -> bool {
        self.cloud_verified
    }

    /// Update LAN write verification without affecting cloud verification.
    pub fn set_lan_verified(&mut self, verified: bool) -> Result<(), DomainError> {
        if verified && self.lan_dp.is_none() {
            return Err(DomainError::VerifiedWithoutLanDp {
                channel_id: self.id.clone(),
            });
        }
        if verified && self.kind == ChannelKind::Unknown {
            return Err(DomainError::UnknownMarkedVerified {
                channel_id: self.id.clone(),
            });
        }
        self.lan_verified = verified;
        Ok(())
    }

    /// Update cloud write verification without affecting LAN verification.
    pub fn set_cloud_verified(&mut self, verified: bool) -> Result<(), DomainError> {
        if verified && self.cloud_code.is_none() {
            return Err(DomainError::VerifiedWithoutCloudCode {
                channel_id: self.id.clone(),
            });
        }
        if verified && self.kind == ChannelKind::Unknown {
            return Err(DomainError::UnknownMarkedVerified {
                channel_id: self.id.clone(),
            });
        }
        self.cloud_verified = verified;
        Ok(())
    }

    pub fn observed(&self) -> Option<&ObservedState> {
        self.observed.as_ref()
    }

    pub fn set_observed(&mut self, observed: ObservedState) {
        self.observed = Some(observed);
    }

    /// Return whether local LAN writes are permitted on this channel.
    pub fn is_writable(&self) -> bool {
        self.is_lan_writable()
    }

    /// Return whether local LAN writes are permitted on this channel.
    pub fn is_lan_writable(&self) -> bool {
        self.kind == ChannelKind::Switch && self.lan_verified && self.lan_dp.is_some()
    }

    /// Return whether cloud writes are permitted on this channel.
    pub fn is_cloud_writable(&self) -> bool {
        self.kind == ChannelKind::Switch && self.cloud_verified && self.cloud_code.is_some()
    }
}

/// Physical device module belonging to a home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    id: DeviceId,
    home_id: HomeId,
    vendor_id: String,
    product_id: Option<String>,
    name: DisplayName,
    state: ConnectionState,
    channels: Vec<Channel>,
}

impl Device {
    /// Construct a device after verifying unique channel IDs and unique LAN DPs.
    pub fn new(
        id: DeviceId,
        home_id: HomeId,
        vendor_id: String,
        product_id: Option<String>,
        name: DisplayName,
        state: ConnectionState,
        channels: Vec<Channel>,
    ) -> Result<Self, DomainError> {
        let mut seen_ids = HashSet::with_capacity(channels.len());
        let mut seen_dps = HashSet::with_capacity(channels.len());
        for channel in &channels {
            if !seen_ids.insert(channel.id()) {
                return Err(DomainError::DuplicateChannelId {
                    device_id: id,
                    channel_id: channel.id().clone(),
                });
            }
            if let Some(dp) = channel.lan_dp()
                && !seen_dps.insert(dp)
            {
                return Err(DomainError::DuplicateLanDp { device_id: id, dp });
            }
        }
        Ok(Self {
            id,
            home_id,
            vendor_id,
            product_id,
            name,
            state,
            channels,
        })
    }

    pub fn id(&self) -> &DeviceId {
        &self.id
    }

    pub fn home_id(&self) -> &HomeId {
        &self.home_id
    }

    pub fn vendor_id(&self) -> &str {
        &self.vendor_id
    }

    pub fn product_id(&self) -> Option<&str> {
        self.product_id.as_deref()
    }

    pub fn name(&self) -> &DisplayName {
        &self.name
    }

    pub fn rename(&mut self, name: DisplayName) {
        self.name = name;
    }

    pub fn state(&self) -> ConnectionState {
        self.state
    }

    pub fn set_state(&mut self, state: ConnectionState) {
        self.state = state;
    }

    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    pub fn channel(&self, channel_id: &ChannelId) -> Option<&Channel> {
        self.channels.iter().find(|ch| ch.id() == channel_id)
    }

    pub fn channel_mut(&mut self, channel_id: &ChannelId) -> Option<&mut Channel> {
        self.channels.iter_mut().find(|ch| ch.id() == channel_id)
    }
}
