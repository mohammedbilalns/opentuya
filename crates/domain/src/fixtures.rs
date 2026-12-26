//! Synthetic development fixtures with non-sensitive placeholder identifiers.

use crate::id::{ChannelId, DeviceId, DisplayName, HomeId, UserId, ValidationError};
use crate::model::{
    Channel, ChannelKind, ConnectionState, Device, DomainError, Home, ObservationSource,
    ObservedState, PropertyValue, User,
};
use std::error::Error;
use std::fmt;

/// Synthetic baseline timestamp (UTC Unix milliseconds) used in fixtures.
pub const FIXTURE_EPOCH_MS: u64 = 1_700_000_000_000;

/// Error returned if a fixture violates an identifier or domain invariant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixtureError {
    Validation(ValidationError),
    Domain(DomainError),
}

impl fmt::Display for FixtureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(err) => err.fmt(f),
            Self::Domain(err) => err.fmt(f),
        }
    }
}

impl Error for FixtureError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Validation(err) => Some(err),
            Self::Domain(err) => Some(err),
        }
    }
}

impl From<ValidationError> for FixtureError {
    fn from(err: ValidationError) -> Self {
        Self::Validation(err)
    }
}

impl From<DomainError> for FixtureError {
    fn from(err: DomainError) -> Self {
        Self::Domain(err)
    }
}

fn switch_channel(
    id: &str,
    name: &str,
    dp: u16,
    initial: Option<bool>,
) -> Result<Channel, FixtureError> {
    let observed = initial.map(|on| ObservedState {
        value: PropertyValue::Bool(on),
        source: ObservationSource::Lan,
        revision: 1,
        observed_ms: FIXTURE_EPOCH_MS,
    });
    Ok(Channel::new(
        ChannelId::new(id)?,
        DisplayName::new(name)?,
        ChannelKind::Switch,
        Some(dp),
        true,
        observed,
    )?)
}

fn readonly_channel(
    id: &str,
    name: &str,
    kind: ChannelKind,
    dp: u16,
    value: PropertyValue,
) -> Result<Channel, FixtureError> {
    let observed = ObservedState {
        value,
        source: ObservationSource::Lan,
        revision: 1,
        observed_ms: FIXTURE_EPOCH_MS,
    };
    Ok(Channel::new(
        ChannelId::new(id)?,
        DisplayName::new(name)?,
        kind,
        Some(dp),
        false,
        Some(observed),
    )?)
}

/// Synthetic household owner account (never linked to an external identity).
pub fn synthetic_owner() -> Result<User, FixtureError> {
    Ok(User::new(
        UserId::new("usr_syn_owner")?,
        DisplayName::new("Example Owner")?,
    ))
}

/// Synthetic home containing the fixture devices.
pub fn synthetic_home() -> Result<Home, FixtureError> {
    let owner = synthetic_owner()?;
    Ok(Home::new(
        HomeId::new("h_syn_main")?,
        DisplayName::new("Example Home")?,
        owner.id().clone(),
    ))
}

/// Eight-channel switch fixture matching the candidate Aziot DP layout.
///
/// Switch channels use DPs 1-6, 141 and 171. Timer DPs 7-8 are kept as
/// read-only `Unknown` properties and master DP 13 stays unverified.
pub fn eight_channel_device() -> Result<Device, FixtureError> {
    const SWITCHES: [(&str, &str, u16); 8] = [
        ("ch_syn_eight_1", "Circuit 1", 1),
        ("ch_syn_eight_2", "Circuit 2", 2),
        ("ch_syn_eight_3", "Circuit 3", 3),
        ("ch_syn_eight_4", "Circuit 4", 4),
        ("ch_syn_eight_5", "Circuit 5", 5),
        ("ch_syn_eight_6", "Circuit 6", 6),
        ("ch_syn_eight_7", "Circuit 7", 141),
        ("ch_syn_eight_8", "Circuit 8", 171),
    ];
    let mut channels = Vec::with_capacity(SWITCHES.len() + 3);
    for (id, name, dp) in SWITCHES {
        channels.push(switch_channel(id, name, dp, Some(false))?);
    }
    channels.push(readonly_channel(
        "ch_syn_eight_timer_7",
        "Timer DP 7 (Read-Only)",
        ChannelKind::Unknown,
        7,
        PropertyValue::Integer(0),
    )?);
    channels.push(readonly_channel(
        "ch_syn_eight_timer_8",
        "Timer DP 8 (Read-Only)",
        ChannelKind::Unknown,
        8,
        PropertyValue::Integer(0),
    )?);
    channels.push(readonly_channel(
        "ch_syn_eight_master",
        "Master Switch (Disabled)",
        ChannelKind::MasterSwitch,
        13,
        PropertyValue::Bool(false),
    )?);
    Ok(Device::new(
        DeviceId::new("dev_syn_eight")?,
        HomeId::new("h_syn_main")?,
        "syn_vendor_eight_0001".to_owned(),
        Some("syn_product_8ch".to_owned()),
        DisplayName::new("Example Eight-Channel Module")?,
        ConnectionState::Online,
        channels,
    )?)
}

/// Two-channel switch fixture with both switch DPs verified for simulation.
pub fn two_channel_device() -> Result<Device, FixtureError> {
    let channels = vec![
        switch_channel("ch_syn_two_1", "Balcony", 1, Some(false))?,
        switch_channel("ch_syn_two_2", "Utility", 2, Some(true))?,
    ];
    Ok(Device::new(
        DeviceId::new("dev_syn_two")?,
        HomeId::new("h_syn_main")?,
        "syn_vendor_two_0002".to_owned(),
        Some("syn_product_2ch".to_owned()),
        DisplayName::new("Example Two-Channel Module")?,
        ConnectionState::Online,
        channels,
    )?)
}

/// Unknown device fixture whose properties remain read-only until verified.
pub fn unknown_device() -> Result<Device, FixtureError> {
    let channels = vec![
        readonly_channel(
            "ch_syn_unknown_dp1",
            "Unverified Property 1",
            ChannelKind::Unknown,
            1,
            PropertyValue::Bool(false),
        )?,
        readonly_channel(
            "ch_syn_unknown_dp101",
            "Unverified Property 101",
            ChannelKind::Unknown,
            101,
            PropertyValue::Text("idle".to_owned()),
        )?,
    ];
    Ok(Device::new(
        DeviceId::new("dev_syn_unknown")?,
        HomeId::new("h_syn_main")?,
        "syn_vendor_unknown_0003".to_owned(),
        None,
        DisplayName::new("Example Unknown Module")?,
        ConnectionState::Unsupported,
        channels,
    )?)
}

/// Offline device fixture with no current observation confirmation.
pub fn offline_device() -> Result<Device, FixtureError> {
    let channels = vec![
        switch_channel("ch_syn_offline_1", "Guest Lamp", 1, None)?,
        switch_channel("ch_syn_offline_2", "Guest Fan", 2, None)?,
    ];
    Ok(Device::new(
        DeviceId::new("dev_syn_offline")?,
        HomeId::new("h_syn_main")?,
        "syn_vendor_offline_0004".to_owned(),
        Some("syn_product_2ch".to_owned()),
        DisplayName::new("Example Offline Module")?,
        ConnectionState::Offline,
        channels,
    )?)
}

/// Return all four standard synthetic device fixtures.
pub fn all_devices() -> Result<Vec<Device>, FixtureError> {
    Ok(vec![
        eight_channel_device()?,
        two_channel_device()?,
        unknown_device()?,
        offline_device()?,
    ])
}
