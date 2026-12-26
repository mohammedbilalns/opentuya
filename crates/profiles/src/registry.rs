//! Profile registry, read-only inspection, and owner-confirmed custom mappings.

use crate::schema::{
    DeviceProfile, ProfileChannelKind, ProfileError, PropertyDataType, validate_profile,
};
use std::collections::{BTreeMap, HashSet};
use tuya_domain::{Channel, ChannelId, ChannelKind, DisplayName};

/// Registry enforcing unambiguous product-to-profile matching.
#[derive(Debug, Default)]
pub struct ProfileRegistry {
    profiles: BTreeMap<String, DeviceProfile>,
}

impl ProfileRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, profile: DeviceProfile) -> Result<(), ProfileError> {
        validate_profile(&profile)?;
        if self.profiles.contains_key(&profile.id) {
            return Err(ProfileError::DuplicateProfileId(profile.id));
        }
        self.profiles.insert(profile.id.clone(), profile);
        Ok(())
    }

    /// Match exactly one profile for `product_id`, rejecting zero or ambiguous hits.
    pub fn match_product(&self, product_id: &str) -> Result<&DeviceProfile, ProfileError> {
        let matches: Vec<&DeviceProfile> = self
            .profiles
            .values()
            .filter(|profile| profile.product_matches.iter().any(|p| p == product_id))
            .collect();
        match matches.as_slice() {
            [] => Err(ProfileError::NoMatch {
                product_id: product_id.to_owned(),
            }),
            [single] => Ok(single),
            many => Err(ProfileError::AmbiguousMatch {
                product_id: product_id.to_owned(),
                profile_ids: many.iter().map(|p| p.id.clone()).collect(),
            }),
        }
    }
}

/// Read-only view of a proposed channel before owner verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedChannel {
    pub key: String,
    pub name: String,
    pub kind: ChannelKind,
    pub lan_dp: Option<u16>,
    pub cloud_code: Option<String>,
    pub optional: bool,
    pub lan_verified: bool,
    pub cloud_verified: bool,
}

/// Read-only view of an optional property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedProperty {
    pub name: String,
    pub data_type: PropertyDataType,
    pub lan_dp: Option<u16>,
    pub cloud_code: Option<String>,
    pub optional: bool,
    pub read_only: bool,
}

/// Read-only inspection output (never enables writes by itself).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileInspection {
    pub profile_id: String,
    pub version: u32,
    pub channels: Vec<InspectedChannel>,
    pub properties: Vec<InspectedProperty>,
}

/// Produce a read-only inspection where all write verification flags start false.
pub fn inspect_profile(profile: &DeviceProfile) -> ProfileInspection {
    let channels = profile
        .channels
        .iter()
        .map(|ch| InspectedChannel {
            key: ch.key.clone(),
            name: ch.name.clone(),
            kind: ch.kind.into(),
            lan_dp: ch.lan_dp,
            cloud_code: ch.cloud_code.clone(),
            optional: ch.optional,
            lan_verified: false,
            cloud_verified: false,
        })
        .collect();
    let properties = profile
        .properties
        .iter()
        .map(|prop| InspectedProperty {
            name: prop.name.clone(),
            data_type: prop.data_type,
            lan_dp: prop.lan_dp,
            cloud_code: prop.cloud_code.clone(),
            optional: prop.optional,
            read_only: true,
        })
        .collect();
    ProfileInspection {
        profile_id: profile.id.clone(),
        version: profile.version,
        channels,
        properties,
    }
}

/// Owner-proposed custom channel mapping with independent LAN and cloud flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomChannelProposal {
    pub channel_id: ChannelId,
    pub name: DisplayName,
    pub kind: ProfileChannelKind,
    pub lan_dp: Option<u16>,
    pub cloud_code: Option<String>,
    pub lan_verified: bool,
    pub cloud_verified: bool,
}

/// Validate and finalize a custom mapping only after explicit owner confirmation.
pub fn confirm_custom_mapping(
    proposals: &[CustomChannelProposal],
    actor_is_owner: bool,
    confirmed: bool,
) -> Result<Vec<Channel>, ProfileError> {
    if !actor_is_owner {
        return Err(ProfileError::OwnerRequired);
    }
    if !confirmed {
        return Err(ProfileError::ConfirmationRequired);
    }

    let mut seen_ids = HashSet::new();
    let mut seen_dps = HashSet::new();
    let mut seen_codes = HashSet::new();
    let mut out = Vec::with_capacity(proposals.len());

    for item in proposals {
        if !seen_ids.insert(item.channel_id.clone()) {
            return Err(ProfileError::DuplicateChannelKey(
                item.channel_id.to_string(),
            ));
        }
        if item.lan_dp.is_none() && item.cloud_code.is_none() {
            return Err(ProfileError::MissingPropertyMapping(
                item.channel_id.to_string(),
            ));
        }
        if let Some(dp) = item.lan_dp {
            if dp == 0 {
                return Err(ProfileError::InvalidLanDp { dp });
            }
            if !seen_dps.insert(dp) {
                return Err(ProfileError::DuplicateLanDp { dp });
            }
        }
        if let Some(code) = item.cloud_code.as_deref() {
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

        let kind: ChannelKind = item.kind.into();
        let mut channel = Channel::new(
            item.channel_id.clone(),
            item.name.clone(),
            kind,
            item.lan_dp,
            if kind == ChannelKind::Unknown {
                false
            } else {
                item.lan_verified
            },
            None,
        )?;
        if let Some(code) = &item.cloud_code {
            channel = channel.with_cloud_mapping(
                code.clone(),
                if kind == ChannelKind::Unknown {
                    false
                } else {
                    item.cloud_verified
                },
            )?;
        }
        out.push(channel);
    }
    Ok(out)
}
