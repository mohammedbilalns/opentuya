//! Single shared household permission matrix matching `docs/architecture.md`.

use crate::error::SharingError;
use rusqlite::{Connection, OptionalExtension, params};
use tuya_domain::{HomeId, UserId};

/// Household role for a principal within one home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeRole {
    Owner,
    Admin,
    Member,
    Guest,
}

/// Role that may be assigned through an invitation or member row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteRole {
    Admin,
    Member,
    Guest,
}

impl InviteRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Member => "member",
            Self::Guest => "guest",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, SharingError> {
        match raw {
            "admin" => Ok(Self::Admin),
            "member" => Ok(Self::Member),
            "guest" => Ok(Self::Guest),
            other => Err(SharingError::Storage(format!("invalid role {other:?}"))),
        }
    }
}

impl From<InviteRole> for HomeRole {
    fn from(role: InviteRole) -> Self {
        match role {
            InviteRole::Admin => Self::Admin,
            InviteRole::Member => Self::Member,
            InviteRole::Guest => Self::Guest,
        }
    }
}

/// Explicit per-channel grant level assignable to guests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantAccess {
    View,
    Control,
}

impl GrantAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Control => "control",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, SharingError> {
        match raw {
            "view" => Ok(Self::View),
            "control" => Ok(Self::Control),
            other => Err(SharingError::Storage(format!(
                "invalid grant access {other:?}"
            ))),
        }
    }
}

/// Authorization actions enforced uniformly across IPC, web, automation, and sharing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeAction {
    ViewChannel {
        grant: Option<GrantAccess>,
    },
    ControlChannel {
        grant: Option<GrantAccess>,
        read_only: bool,
    },
    EditRoomsAndGroups,
    EditAutomations,
    ManageMembersAndGuests,
    ManageAdmins,
    TransferOwnership,
    ImportDeviceCredentials {
        is_local_owner: bool,
    },
}

/// Evaluate the single authoritative household permission matrix.
pub fn authorize(role: Option<HomeRole>, action: HomeAction) -> bool {
    let Some(role) = role else {
        return false;
    };
    match action {
        HomeAction::ViewChannel { grant } => match role {
            HomeRole::Owner | HomeRole::Admin | HomeRole::Member => true,
            HomeRole::Guest => grant.is_some(),
        },
        HomeAction::ControlChannel { grant, read_only } => {
            if read_only {
                return false;
            }
            match role {
                HomeRole::Owner | HomeRole::Admin | HomeRole::Member => true,
                HomeRole::Guest => grant == Some(GrantAccess::Control),
            }
        }
        HomeAction::EditRoomsAndGroups
        | HomeAction::EditAutomations
        | HomeAction::ManageMembersAndGuests => matches!(role, HomeRole::Owner | HomeRole::Admin),
        HomeAction::ManageAdmins | HomeAction::TransferOwnership => role == HomeRole::Owner,
        HomeAction::ImportDeviceCredentials { is_local_owner } => {
            role == HomeRole::Owner && is_local_owner
        }
    }
}

/// Resolve a user's active role in `home_id` at `now_ms`, honoring expiry immediately.
pub fn lookup_home_role(
    conn: &Connection,
    home_id: &HomeId,
    user_id: &UserId,
    now_ms: u64,
) -> Result<Option<HomeRole>, SharingError> {
    let owner_id: Option<String> = conn
        .query_row(
            "SELECT owner_id FROM homes WHERE id = ?1;",
            params![home_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let Some(owner_id) = owner_id else {
        return Ok(None);
    };
    if owner_id == user_id.as_str() {
        return Ok(Some(HomeRole::Owner));
    }

    let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let member_role: Option<String> = conn
        .query_row(
            "SELECT role FROM members
             WHERE home_id = ?1 AND user_id = ?2
               AND (expires_ms IS NULL OR expires_ms > ?3);",
            params![home_id.as_str(), user_id.as_str(), now],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    member_role
        .map(|raw| InviteRole::parse(&raw).map(HomeRole::from))
        .transpose()
}
