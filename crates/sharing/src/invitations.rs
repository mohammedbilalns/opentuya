//! Single-use expiring invitations, room-to-channel grant snapshots, and atomic redemption.

use crate::error::SharingError;
use crate::permissions::{GrantAccess, HomeAction, InviteRole, authorize, lookup_home_role};
use crate::sessions::token_digest;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{Connection, TransactionBehavior, params};
use std::collections::BTreeMap;
use tuya_domain::{ChannelId, HomeId, UserId};

/// Explicit per-channel grant selection included in a guest invitation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelGrantSelection {
    pub channel_id: ChannelId,
    pub access: GrantAccess,
}

/// Exact invitation summary displayed before generating a shareable QR code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationPreview {
    pub home_id: HomeId,
    pub role: InviteRole,
    pub grants: Vec<ChannelGrantSelection>,
    pub expires_ms: u64,
}

/// Newly created invitation carrying the secret only in the URL fragment.
pub struct IssuedInvitation {
    pub invitation_id: String,
    pub preview: InvitationPreview,
    pub secret_token: String,
    pub fragment_url: String,
}

/// Redeemed membership summary returned after committing an invite acceptance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedeemedMembership {
    pub home_id: HomeId,
    pub user_id: UserId,
    pub role: InviteRole,
    pub grants_copied: usize,
}

/// Remove the URL fragment (`#...`) so invitation secrets never remain in history or analytics.
pub fn sanitize_invite_url(raw_url: &str) -> String {
    raw_url
        .split_once('#')
        .map_or_else(|| raw_url.to_owned(), |(base, _)| base.to_owned())
}

/// Snapshot room selections into explicit channel grants so future devices remain private.
pub fn snapshot_room_grants(
    conn: &Connection,
    home_id: &HomeId,
    room_ids: &[&str],
    access: GrantAccess,
) -> Result<Vec<ChannelGrantSelection>, SharingError> {
    let mut by_channel: BTreeMap<ChannelId, GrantAccess> = BTreeMap::new();
    for room_id in room_ids {
        let mut stmt = conn
            .prepare("SELECT id FROM channels WHERE home_id = ?1 AND room_id = ?2;")
            .map_err(|e| SharingError::Storage(e.to_string()))?;
        let ids = stmt
            .query_map(params![home_id.as_str(), room_id], |r| {
                r.get::<_, String>(0)
            })
            .map_err(|e| SharingError::Storage(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| SharingError::Storage(e.to_string()))?;
        for raw in ids {
            let ch = ChannelId::new(raw).map_err(|e| SharingError::Storage(e.to_string()))?;
            by_channel.insert(ch, access);
        }
    }
    Ok(by_channel
        .into_iter()
        .map(|(channel_id, access)| ChannelGrantSelection { channel_id, access })
        .collect())
}

fn required_action_for_role(role: InviteRole) -> HomeAction {
    match role {
        InviteRole::Admin => HomeAction::ManageAdmins,
        InviteRole::Member | InviteRole::Guest => HomeAction::ManageMembersAndGuests,
    }
}

/// Create a single-use expiring invitation after preview confirmation, storing only its digest.
#[allow(clippy::too_many_arguments)]
pub fn create_invitation(
    conn: &mut Connection,
    home_id: &HomeId,
    issuer_id: &UserId,
    role: InviteRole,
    grants: &[ChannelGrantSelection],
    base_url: &str,
    expires_ms: u64,
    now_ms: u64,
    preview_confirmed: bool,
) -> Result<IssuedInvitation, SharingError> {
    if !preview_confirmed {
        return Err(SharingError::PreviewConfirmationRequired);
    }
    if expires_ms <= now_ms {
        return Err(SharingError::InvitationInvalidOrExpired);
    }
    let issuer_role = lookup_home_role(conn, home_id, issuer_id, now_ms)?;
    if !authorize(issuer_role, required_action_for_role(role)) {
        return Err(SharingError::Forbidden);
    }

    let mut deduped: BTreeMap<ChannelId, GrantAccess> = BTreeMap::new();
    if role == InviteRole::Guest {
        for g in grants {
            deduped.insert(g.channel_id.clone(), g.access);
        }
    }
    let final_grants: Vec<ChannelGrantSelection> = deduped
        .into_iter()
        .map(|(channel_id, access)| ChannelGrantSelection { channel_id, access })
        .collect();

    let mut raw_bytes = [0u8; 32];
    getrandom::fill(&mut raw_bytes).map_err(|e| SharingError::EntropyFailure(e.to_string()))?;
    let secret_token = URL_SAFE_NO_PAD.encode(raw_bytes);
    let digest = token_digest(&secret_token);

    let mut id_bytes = [0u8; 8];
    getrandom::fill(&mut id_bytes).map_err(|e| SharingError::EntropyFailure(e.to_string()))?;
    let invitation_id = format!("inv_{}", URL_SAFE_NO_PAD.encode(id_bytes));
    let expires_i64 = i64::try_from(expires_ms).unwrap_or(i64::MAX);

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    tx.execute(
        "INSERT INTO invitations (home_id, id, issuer_id, role, token_digest, expires_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6);",
        params![
            home_id.as_str(),
            invitation_id,
            issuer_id.as_str(),
            role.as_str(),
            digest.as_slice(),
            expires_i64
        ],
    )
    .map_err(|e| SharingError::Storage(e.to_string()))?;
    for grant in &final_grants {
        tx.execute(
            "INSERT INTO invitation_grants (home_id, invitation_id, channel_id, access)
             VALUES (?1, ?2, ?3, ?4);",
            params![
                home_id.as_str(),
                invitation_id,
                grant.channel_id.as_str(),
                grant.access.as_str()
            ],
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    }
    tx.commit()
        .map_err(|e| SharingError::Storage(e.to_string()))?;

    let fragment_url = format!("{}#invite={secret_token}", sanitize_invite_url(base_url));
    Ok(IssuedInvitation {
        invitation_id,
        preview: InvitationPreview {
            home_id: home_id.clone(),
            role,
            grants: final_grants,
            expires_ms,
        },
        secret_token,
        fragment_url,
    })
}

/// Redeem a single-use invitation atomically after authentication, rechecking issuer authority.
pub fn redeem_invitation(
    conn: &mut Connection,
    authenticated_user: Option<&UserId>,
    raw_token: &str,
    now_ms: u64,
) -> Result<RedeemedMembership, SharingError> {
    let Some(user_id) = authenticated_user else {
        return Err(SharingError::AuthenticationRequired);
    };
    let digest = token_digest(raw_token);
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let mut stmt = tx
        .prepare(
            "SELECT home_id, id, issuer_id, role, expires_ms, used_ms, revoked_ms
             FROM invitations
             WHERE token_digest = ?1;",
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let mut rows = stmt
        .query(params![digest.as_slice()])
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let Some(r) = rows
        .next()
        .map_err(|e| SharingError::Storage(e.to_string()))?
    else {
        return Err(SharingError::InvitationInvalidOrExpired);
    };
    let home_raw: String = r.get(0).map_err(|e| SharingError::Storage(e.to_string()))?;
    let invite_id: String = r.get(1).map_err(|e| SharingError::Storage(e.to_string()))?;
    let issuer_raw: String = r.get(2).map_err(|e| SharingError::Storage(e.to_string()))?;
    let role_raw: String = r.get(3).map_err(|e| SharingError::Storage(e.to_string()))?;
    let expires_ms: i64 = r.get(4).map_err(|e| SharingError::Storage(e.to_string()))?;
    let used_ms: Option<i64> = r.get(5).map_err(|e| SharingError::Storage(e.to_string()))?;
    let revoked_ms: Option<i64> = r.get(6).map_err(|e| SharingError::Storage(e.to_string()))?;
    drop(rows);
    drop(stmt);
    if used_ms.is_some() || revoked_ms.is_some() || now_ms >= u64::try_from(expires_ms).unwrap_or(0)
    {
        return Err(SharingError::InvitationInvalidOrExpired);
    }

    let home_id = HomeId::new(home_raw).map_err(|e| SharingError::Storage(e.to_string()))?;
    let issuer_id = UserId::new(issuer_raw).map_err(|e| SharingError::Storage(e.to_string()))?;
    let role = InviteRole::parse(&role_raw)?;

    // Recheck issuer authority inside the redemption transaction.
    let issuer_role = lookup_home_role(&tx, &home_id, &issuer_id, now_ms)?;
    if !authorize(issuer_role, required_action_for_role(role)) {
        return Err(SharingError::IssuerAuthorityRevoked);
    }

    let updated = tx
        .execute(
            "UPDATE invitations
             SET used_ms = ?1
             WHERE home_id = ?2 AND id = ?3
               AND used_ms IS NULL AND revoked_ms IS NULL AND expires_ms > ?1;",
            params![now_i64, home_id.as_str(), invite_id],
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    if updated != 1 {
        return Err(SharingError::InvitationInvalidOrExpired);
    }

    tx.execute(
        "INSERT INTO members (home_id, user_id, role, expires_ms)
         VALUES (?1, ?2, ?3, NULL);",
        params![home_id.as_str(), user_id.as_str(), role.as_str()],
    )
    .map_err(|e| SharingError::Storage(e.to_string()))?;

    let grants_copied = tx
        .execute(
            "INSERT INTO grants (home_id, user_id, channel_id, access)
             SELECT home_id, ?1, channel_id, access
             FROM invitation_grants
             WHERE home_id = ?2 AND invitation_id = ?3;",
            params![user_id.as_str(), home_id.as_str(), invite_id],
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;

    tx.execute(
        "INSERT INTO audit_events (home_id, actor_id, action, target_id, outcome, created_ms)
         VALUES (?1, ?2, 'invitation.redeem', ?3, 'accepted', ?4);",
        params![home_id.as_str(), user_id.as_str(), invite_id, now_i64],
    )
    .map_err(|e| SharingError::Storage(e.to_string()))?;
    tx.commit()
        .map_err(|e| SharingError::Storage(e.to_string()))?;

    Ok(RedeemedMembership {
        home_id,
        user_id: user_id.clone(),
        role,
        grants_copied,
    })
}
