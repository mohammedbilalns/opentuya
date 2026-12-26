//! TOML device profile schema, validation, read-only inspection, and custom mapping confirmation.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::error::Error;
use std::fmt;
use tuya_domain::{ChannelKind, DomainError, ValidationError};

/// Supported TOML profile schema version.
pub const PROFILE_SCHEMA_VERSION: u32 = 1;

/// Validation, matching, or confirmation error for device profiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileError {
    Parse(String),
    UnsupportedVersion {
        found: u32,
        supported: u32,
    },
    EmptyField(&'static str),
    InvalidLanDp {
        dp: u16,
    },
    DuplicateChannelKey(String),
    DuplicateLanDp {
        dp: u16,
    },
    DuplicateCloudCode {
        code: String,
    },
    MissingPropertyMapping(String),
    WritableOptionalProperty(String),
    DuplicateProfileId(String),
    NoMatch {
        product_id: String,
    },
    AmbiguousMatch {
        product_id: String,
        profile_ids: Vec<String>,
    },
    OwnerRequired,
    ConfirmationRequired,
    Validation(ValidationError),
    Domain(DomainError),
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(msg) => write!(f, "profile parse error: {msg}"),
            Self::UnsupportedVersion { found, supported } => write!(
                f,
                "unsupported profile version {found} (supported: {supported})"
            ),
            Self::EmptyField(field) => write!(f, "profile field {field} must not be empty"),
            Self::InvalidLanDp { dp } => write!(f, "invalid LAN DP {dp}; must be > 0"),
            Self::DuplicateChannelKey(k) => write!(f, "duplicate channel key {k:?}"),
            Self::DuplicateLanDp { dp } => write!(f, "duplicate LAN DP assignment: {dp}"),
            Self::DuplicateCloudCode { code } => {
                write!(f, "duplicate cloud code assignment: {code:?}")
            }
            Self::MissingPropertyMapping(name) => {
                write!(f, "entry {name:?} must specify lan_dp and/or cloud_code")
            }
            Self::WritableOptionalProperty(name) => {
                write!(f, "optional property {name:?} must remain read-only")
            }
            Self::DuplicateProfileId(id) => write!(f, "duplicate profile id {id:?}"),
            Self::NoMatch { product_id } => {
                write!(f, "no profile matches product {product_id:?}")
            }
            Self::AmbiguousMatch {
                product_id,
                profile_ids,
            } => write!(
                f,
                "ambiguous profile match for product {product_id:?}: {profile_ids:?}"
            ),
            Self::OwnerRequired => {
                f.write_str("owner authorization is required to confirm custom mappings")
            }
            Self::ConfirmationRequired => {
                f.write_str("explicit owner confirmation is required to save custom mappings")
            }
            Self::Validation(err) => err.fmt(f),
            Self::Domain(err) => err.fmt(f),
        }
    }
}

impl Error for ProfileError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Validation(err) => Some(err),
            Self::Domain(err) => Some(err),
            _ => None,
        }
    }
}

impl From<ValidationError> for ProfileError {
    fn from(err: ValidationError) -> Self {
        Self::Validation(err)
    }
}

impl From<DomainError> for ProfileError {
    fn from(err: DomainError) -> Self {
        Self::Domain(err)
    }
}

/// Supported property data types in profiles (unsupported strings fail parsing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyDataType {
    Bool,
    Integer,
    Text,
}

/// Supported channel kinds in profiles (unsupported strings fail parsing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileChannelKind {
    Switch,
    MasterSwitch,
    Unknown,
}

impl From<ProfileChannelKind> for ChannelKind {
    fn from(kind: ProfileChannelKind) -> Self {
        match kind {
            ProfileChannelKind::Switch => Self::Switch,
            ProfileChannelKind::MasterSwitch => Self::MasterSwitch,
            ProfileChannelKind::Unknown => Self::Unknown,
        }
    }
}

/// Channel mapping entry inside a TOML device profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileChannel {
    pub key: String,
    pub name: String,
    pub kind: ProfileChannelKind,
    pub lan_dp: Option<u16>,
    pub cloud_code: Option<String>,
    #[serde(default)]
    pub optional: bool,
}

/// Optional read-only property metadata inside a TOML device profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileProperty {
    pub name: String,
    pub data_type: PropertyDataType,
    pub lan_dp: Option<u16>,
    pub cloud_code: Option<String>,
    #[serde(default = "default_true")]
    pub optional: bool,
    #[serde(default = "default_true")]
    pub read_only: bool,
}

fn default_true() -> bool {
    true
}

/// Validated TOML device profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceProfile {
    pub version: u32,
    pub id: String,
    pub name: String,
    pub product_matches: Vec<String>,
    #[serde(default)]
    pub channels: Vec<ProfileChannel>,
    #[serde(default)]
    pub properties: Vec<ProfileProperty>,
}

/// Parse and validate a TOML device profile.
pub fn parse_profile(raw_toml: &str) -> Result<DeviceProfile, ProfileError> {
    let profile: DeviceProfile =
        toml::from_str(raw_toml).map_err(|err| ProfileError::Parse(err.to_string()))?;
    validate_profile(&profile)?;
    Ok(profile)
}

/// Validate schema version, product matches, uniqueness, and read-only optional properties.
pub fn validate_profile(profile: &DeviceProfile) -> Result<(), ProfileError> {
    if profile.version != PROFILE_SCHEMA_VERSION {
        return Err(ProfileError::UnsupportedVersion {
            found: profile.version,
            supported: PROFILE_SCHEMA_VERSION,
        });
    }
    if profile.id.trim().is_empty() {
        return Err(ProfileError::EmptyField("id"));
    }
    if profile.name.trim().is_empty() {
        return Err(ProfileError::EmptyField("name"));
    }
    if profile.product_matches.is_empty()
        || profile.product_matches.iter().any(|p| p.trim().is_empty())
    {
        return Err(ProfileError::EmptyField("product_matches"));
    }

    let mut seen_keys = HashSet::new();
    let mut seen_dps = HashSet::new();
    let mut seen_codes = HashSet::new();

    for ch in &profile.channels {
        if ch.key.trim().is_empty() {
            return Err(ProfileError::EmptyField("channels.key"));
        }
        if ch.name.trim().is_empty() {
            return Err(ProfileError::EmptyField("channels.name"));
        }
        if !seen_keys.insert(ch.key.as_str()) {
            return Err(ProfileError::DuplicateChannelKey(ch.key.clone()));
        }
        record_mapping(
            &ch.name,
            ch.lan_dp,
            ch.cloud_code.as_deref(),
            &mut seen_dps,
            &mut seen_codes,
        )?;
    }

    for prop in &profile.properties {
        if prop.name.trim().is_empty() {
            return Err(ProfileError::EmptyField("properties.name"));
        }
        if !prop.read_only {
            return Err(ProfileError::WritableOptionalProperty(prop.name.clone()));
        }
        record_mapping(
            &prop.name,
            prop.lan_dp,
            prop.cloud_code.as_deref(),
            &mut seen_dps,
            &mut seen_codes,
        )?;
    }
    Ok(())
}

fn record_mapping<'a>(
    entry_name: &str,
    lan_dp: Option<u16>,
    cloud_code: Option<&'a str>,
    seen_dps: &mut HashSet<u16>,
    seen_codes: &mut HashSet<&'a str>,
) -> Result<(), ProfileError> {
    if lan_dp.is_none() && cloud_code.is_none() {
        return Err(ProfileError::MissingPropertyMapping(entry_name.to_owned()));
    }
    if let Some(dp) = lan_dp {
        if dp == 0 {
            return Err(ProfileError::InvalidLanDp { dp });
        }
        if !seen_dps.insert(dp) {
            return Err(ProfileError::DuplicateLanDp { dp });
        }
    }
    if let Some(code) = cloud_code {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Err(ProfileError::EmptyField("cloud_code"));
        }
        if !seen_codes.insert(trimmed) {
            return Err(ProfileError::DuplicateCloudCode {
                code: trimmed.to_owned(),
            });
        }
    }
    Ok(())
}
