//! Native Smart Life sharing gates, read-back mutations, denial messages, and account disconnect.

use crate::account::{
    AccountKey, AccountTokenRegistry, CapabilityStatus, CapabilityTable, CloudCapability,
    CloudError,
};

/// Distinguishes local household sharing from optional vendor Smart Life sharing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MembershipDomain {
    HouseholdLocal,
    SmartLifeNative,
}

impl MembershipDomain {
    pub fn section_title(self) -> &'static str {
        match self {
            Self::HouseholdLocal => "Household Members (Local)",
            Self::SmartLifeNative => "Smart Life Members (Upstream)",
        }
    }

    pub fn invite_action_label(self) -> &'static str {
        match self {
            Self::HouseholdLocal => "Invite to Household",
            Self::SmartLifeNative => "Invite in Smart Life",
        }
    }
}

/// Separate upstream Smart Life member snapshot record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMemberRecord {
    pub upstream_member_id: String,
    pub display_name: String,
    pub role: String,
}

/// Independent feature gates for native Smart Life member mutations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NativeMutationGates {
    pub invite_enabled: bool,
    pub role_update_enabled: bool,
    pub remove_enabled: bool,
}

impl NativeMutationGates {
    /// Enable each mutation independently only after test-home verification.
    pub fn from_capabilities(caps: &CapabilityTable) -> Self {
        Self {
            invite_enabled: caps.is_supported(CloudCapability::AddMember),
            role_update_enabled: caps.is_supported(CloudCapability::EditMember),
            remove_enabled: caps.is_supported(CloudCapability::RemoveMember),
        }
    }
}

/// View mode returned for the Smart Life members section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeSectionMode {
    ReadOnly {
        reason: String,
        vendor_app_instructions: &'static str,
    },
    Interactive(NativeMutationGates),
}

pub const VENDOR_APP_FALLBACK_HINT: &str =
    "Manage Smart Life members directly in the Smart Life app under Home Management.";

/// Derive read-only vs gated interactive mode from observed capabilities.
pub fn native_section_mode(caps: &CapabilityTable) -> NativeSectionMode {
    let gates = NativeMutationGates::from_capabilities(caps);
    if !gates.invite_enabled && !gates.role_update_enabled && !gates.remove_enabled {
        let status = caps.get(CloudCapability::AddMember);
        let reason = match status {
            CapabilityStatus::Denied => "Provider denied native member management.".to_owned(),
            CapabilityStatus::Untested => {
                "Native member management has not been verified yet.".to_owned()
            }
            _ => "Native member management is unavailable for this account/region.".to_owned(),
        };
        return NativeSectionMode::ReadOnly {
            reason,
            vendor_app_instructions: VENDOR_APP_FALLBACK_HINT,
        };
    }
    NativeSectionMode::Interactive(gates)
}

/// Substitution boundary for authorized Smart Life member API operations.
pub trait NativeSharingProvider {
    fn list_members(
        &mut self,
        account: &AccountKey,
        upstream_home_id: &str,
    ) -> Result<Vec<NativeMemberRecord>, CloudError>;
    fn invite_member(
        &mut self,
        account: &AccountKey,
        upstream_home_id: &str,
        account_schema_id: &str,
        role: &str,
    ) -> Result<(), CloudError>;
    fn update_member_role(
        &mut self,
        account: &AccountKey,
        upstream_home_id: &str,
        member_id: &str,
        role: &str,
    ) -> Result<(), CloudError>;
    fn remove_member(
        &mut self,
        account: &AccountKey,
        upstream_home_id: &str,
        member_id: &str,
    ) -> Result<(), CloudError>;
}

/// Invite a Smart Life member only when gated on, then read back confirmed membership.
pub fn invite_native_member_with_readback(
    provider: &mut dyn NativeSharingProvider,
    caps: &CapabilityTable,
    account: &AccountKey,
    upstream_home_id: &str,
    account_schema_id: &str,
    role: &str,
) -> Result<Vec<NativeMemberRecord>, CloudError> {
    if !NativeMutationGates::from_capabilities(caps).invite_enabled {
        return Err(CloudError::CapabilityUnavailable(
            CloudCapability::AddMember,
        ));
    }
    provider.invite_member(account, upstream_home_id, account_schema_id, role)?;
    provider.list_members(account, upstream_home_id)
}

/// Update a Smart Life member's role only when gated on, then read back confirmed membership.
pub fn update_native_role_with_readback(
    provider: &mut dyn NativeSharingProvider,
    caps: &CapabilityTable,
    account: &AccountKey,
    upstream_home_id: &str,
    member_id: &str,
    role: &str,
) -> Result<Vec<NativeMemberRecord>, CloudError> {
    if !NativeMutationGates::from_capabilities(caps).role_update_enabled {
        return Err(CloudError::CapabilityUnavailable(
            CloudCapability::EditMember,
        ));
    }
    provider.update_member_role(account, upstream_home_id, member_id, role)?;
    provider.list_members(account, upstream_home_id)
}

/// Remove a Smart Life member only when gated on, then read back confirmed membership.
pub fn remove_native_member_with_readback(
    provider: &mut dyn NativeSharingProvider,
    caps: &CapabilityTable,
    account: &AccountKey,
    upstream_home_id: &str,
    member_id: &str,
) -> Result<Vec<NativeMemberRecord>, CloudError> {
    if !NativeMutationGates::from_capabilities(caps).remove_enabled {
        return Err(CloudError::CapabilityUnavailable(
            CloudCapability::RemoveMember,
        ));
    }
    provider.remove_member(account, upstream_home_id, member_id)?;
    provider.list_members(account, upstream_home_id)
}

/// Format an explicit explanation for provider or regional denials without altering local grants.
pub fn explain_native_denial(err: &CloudError) -> String {
    match err {
        CloudError::RegionalRestriction(msg) => format!(
            "Cross-region or regional restriction ({msg}). Your local household permissions remain unchanged; {VENDOR_APP_FALLBACK_HINT}"
        ),
        CloudError::CapabilityUnavailable(cap) => format!(
            "Smart Life operation '{}' is disabled or unavailable. Local household invitations are separate and were not created automatically.",
            cap.as_str()
        ),
        other => format!(
            "Smart Life request failed ({other}). Local household permissions remain independent and unchanged."
        ),
    }
}

/// Disconnect one cloud account by deleting only its credentials, preserving unrelated homes.
pub fn disconnect_cloud_account(registry: &AccountTokenRegistry, key: &AccountKey) -> bool {
    registry.remove_account(key)
}
