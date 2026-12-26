//! Member revocation (cascading invites and queued writes) and atomic ownership transfer.

use crate::error::SharingError;
use crate::permissions::{HomeAction, HomeRole, InviteRole, authorize, lookup_home_role};
use rusqlite::{Connection, TransactionBehavior, params};
use tuya_domain::{HomeId, UserId};

/// Side effects reported after revoking a member so callers close active streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevocationEffect {
    pub home_id: HomeId,
    pub revoked_user_id: UserId,
    pub invalidated_invitations: usize,
    pub cancelled_commands: usize,
    pub close_streams: bool,
}

/// Revoke a member, cascade grants, invalidate their invites, and cancel undispatched work.
pub fn revoke_member(
    conn: &mut Connection,
    home_id: &HomeId,
    actor_id: &UserId,
    target_user_id: &UserId,
    now_ms: u64,
) -> Result<RevocationEffect, SharingError> {
    let actor_role = lookup_home_role(conn, home_id, actor_id, now_ms)?;
    let target_role = lookup_home_role(conn, home_id, target_user_id, now_ms)?;
    if target_role == Some(HomeRole::Owner) {
        return Err(SharingError::Forbidden);
    }
    let required = if target_role == Some(HomeRole::Admin) {
        HomeAction::ManageAdmins
    } else {
        HomeAction::ManageMembersAndGuests
    };
    if !authorize(actor_role, required) {
        return Err(SharingError::Forbidden);
    }

    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| SharingError::Storage(e.to_string()))?;

    tx.execute(
        "DELETE FROM members WHERE home_id = ?1 AND user_id = ?2;",
        params![home_id.as_str(), target_user_id.as_str()],
    )
    .map_err(|e| SharingError::Storage(e.to_string()))?;

    let invalidated_invitations = tx
        .execute(
            "UPDATE invitations
             SET revoked_ms = ?1
             WHERE home_id = ?2 AND issuer_id = ?3
               AND used_ms IS NULL AND revoked_ms IS NULL;",
            params![now_i64, home_id.as_str(), target_user_id.as_str()],
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;

    let cancelled_commands = tx
        .execute(
            "UPDATE commands
             SET status = 'cancelled', finished_ms = ?1
             WHERE home_id = ?2 AND actor_id = ?3 AND status = 'pending';",
            params![now_i64, home_id.as_str(), target_user_id.as_str()],
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;

    tx.execute(
        "INSERT INTO audit_events (home_id, actor_id, action, target_id, outcome, created_ms)
         VALUES (?1, ?2, 'member.revoke', ?3, 'revoked', ?4);",
        params![
            home_id.as_str(),
            actor_id.as_str(),
            target_user_id.as_str(),
            now_i64
        ],
    )
    .map_err(|e| SharingError::Storage(e.to_string()))?;
    tx.commit()
        .map_err(|e| SharingError::Storage(e.to_string()))?;

    Ok(RevocationEffect {
        home_id: home_id.clone(),
        revoked_user_id: target_user_id.clone(),
        invalidated_invitations,
        cancelled_commands,
        close_streams: true,
    })
}

/// Transfer home ownership atomically while keeping exactly one owner outside `members`.
pub fn transfer_ownership(
    conn: &mut Connection,
    home_id: &HomeId,
    current_owner_id: &UserId,
    new_owner_id: &UserId,
    former_owner_role: Option<InviteRole>,
    now_ms: u64,
) -> Result<(), SharingError> {
    if current_owner_id == new_owner_id {
        return Err(SharingError::InvalidOwnershipTransfer(
            "incoming owner matches current owner".to_owned(),
        ));
    }
    let actor_role = lookup_home_role(conn, home_id, current_owner_id, now_ms)?;
    if !authorize(actor_role, HomeAction::TransferOwnership) {
        return Err(SharingError::Forbidden);
    }

    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| SharingError::Storage(e.to_string()))?;

    tx.execute(
        "DELETE FROM members WHERE home_id = ?1 AND user_id = ?2;",
        params![home_id.as_str(), new_owner_id.as_str()],
    )
    .map_err(|e| SharingError::Storage(e.to_string()))?;

    let updated = tx
        .execute(
            "UPDATE homes SET owner_id = ?1 WHERE id = ?2 AND owner_id = ?3;",
            params![
                new_owner_id.as_str(),
                home_id.as_str(),
                current_owner_id.as_str()
            ],
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    if updated != 1 {
        return Err(SharingError::InvalidOwnershipTransfer(
            "current owner mismatch".to_owned(),
        ));
    }

    if let Some(role) = former_owner_role {
        tx.execute(
            "INSERT INTO members (home_id, user_id, role, expires_ms)
             VALUES (?1, ?2, ?3, NULL);",
            params![home_id.as_str(), current_owner_id.as_str(), role.as_str()],
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    }

    tx.execute(
        "INSERT INTO audit_events (home_id, actor_id, action, target_id, outcome, created_ms)
         VALUES (?1, ?2, 'home.transfer_ownership', ?3, 'transferred', ?4);",
        params![
            home_id.as_str(),
            current_owner_id.as_str(),
            new_owner_id.as_str(),
            now_i64
        ],
    )
    .map_err(|e| SharingError::Storage(e.to_string()))?;
    tx.commit()
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    Ok(())
}
