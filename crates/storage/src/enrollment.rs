//! Device enrollment, orphan credential cleanup, and authorized key rotation.

use crate::error::StorageError;
use crate::import::{ImportBatch, ImportCandidate};
use crate::secrets::{LocalKey, SecretRef, SecretStore};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tuya_domain::trace::mask_identifier;
use tuya_domain::{DeviceId, HomeId};

/// Per-device outcome produced when importing into an explicitly selected home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportOutcome {
    Enrolled {
        device_id: DeviceId,
        masked_vendor_id: String,
    },
    AlreadyEnrolled {
        device_id: DeviceId,
        masked_vendor_id: String,
    },
    KeyChangeDetected {
        device_id: DeviceId,
        masked_vendor_id: String,
        prompt: String,
    },
}

/// Summary of an import run, including validation issues from parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub home_id: HomeId,
    pub outcomes: Vec<ImportOutcome>,
    pub skipped_issues: usize,
}

/// Result of an authorized local key replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRotationResult {
    pub device_id: DeviceId,
    pub old_key_ref: Option<String>,
    pub new_key_ref: String,
    pub old_key_retired: bool,
}

/// Enroll validated candidates into an explicitly selected home.
///
/// Refuses to run when `target_home` is `None`. Repeating an identical import is
/// idempotent and creates no duplicate database rows or credentials.
pub fn enroll_import(
    conn: &mut Connection,
    store: &dyn SecretStore,
    target_home: Option<&HomeId>,
    batch: &ImportBatch,
) -> Result<ImportReport, StorageError> {
    let home_id = target_home.ok_or(StorageError::HomeSelectionRequired)?;
    ensure_home_exists(conn, home_id)?;

    let mut outcomes = Vec::with_capacity(batch.candidates().len());
    for candidate in batch.candidates() {
        outcomes.push(enroll_candidate(conn, store, home_id, candidate)?);
    }
    Ok(ImportReport {
        home_id: home_id.clone(),
        outcomes,
        skipped_issues: batch.preview().issues.len(),
    })
}

/// Enroll a single candidate device, cleaning up any orphan secret if SQLite fails.
pub fn enroll_candidate(
    conn: &mut Connection,
    store: &dyn SecretStore,
    home_id: &HomeId,
    candidate: &ImportCandidate,
) -> Result<ImportOutcome, StorageError> {
    ensure_home_exists(conn, home_id)?;
    let masked_vendor_id = mask_identifier(&candidate.vendor_id);

    if let Some((existing_id, existing_ref)) =
        find_device_by_vendor(conn, home_id, &candidate.vendor_id)?
    {
        let matches_existing = match existing_ref.as_deref() {
            Some(raw_ref) => match store.get(&SecretRef::from_stored(raw_ref))? {
                Some(stored) => stored == candidate.local_key,
                None => false,
            },
            None => false,
        };
        if matches_existing {
            return Ok(ImportOutcome::AlreadyEnrolled {
                device_id: existing_id,
                masked_vendor_id,
            });
        }
        return Ok(ImportOutcome::KeyChangeDetected {
            device_id: existing_id.clone(),
            masked_vendor_id: masked_vendor_id.clone(),
            prompt: format!(
                "device {existing_id} ({masked_vendor_id}) has a changed local key; verify re-pairing and authorize key replacement"
            ),
        });
    }

    let device_id = derive_device_id(home_id, &candidate.vendor_id)?;
    let key_ref = SecretRef::for_device(home_id, &device_id, 1);

    // Store the secret first; if SQLite fails afterwards, delete the orphan immediately.
    store.put(&key_ref, &candidate.local_key)?;

    let db_result = (|| -> Result<(), StorageError> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO devices (home_id, id, vendor_id, name, product_id, protocol, host_hint, key_ref)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8);",
            params![
                home_id.as_str(),
                device_id.as_str(),
                candidate.vendor_id,
                candidate.name,
                candidate.product_id,
                candidate.protocol,
                candidate.host_hint,
                key_ref.as_str(),
            ],
        )?;
        tx.execute(
            "INSERT INTO audit_events (home_id, actor_id, action, target_id, outcome, created_ms)
             VALUES (?1, NULL, 'device.enroll', ?2, 'enrolled', 0);",
            params![home_id.as_str(), device_id.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    })();

    if let Err(cause) = db_result {
        if let Err(cleanup_err) = store.delete(&key_ref) {
            return Err(StorageError::OrphanCleanupFailed {
                key_ref: key_ref.to_string(),
                cause: cause.to_string(),
                cleanup_error: format!("{cleanup_err:?}"),
            });
        }
        return Err(cause);
    }

    Ok(ImportOutcome::Enrolled {
        device_id,
        masked_vendor_id,
    })
}

/// Replace a device's local key after authorized confirmation without altering identity.
///
/// Writes the replacement credential first, updates SQLite second (cleaning up
/// the new orphan on failure), and retires the old credential last.
pub fn replace_device_key(
    conn: &mut Connection,
    store: &dyn SecretStore,
    home_id: &HomeId,
    device_id: &DeviceId,
    new_key: &LocalKey,
    authorized: bool,
) -> Result<KeyRotationResult, StorageError> {
    if !authorized {
        return Err(StorageError::KeyReplacementUnauthorized);
    }
    let old_key_ref: Option<String> = conn
        .query_row(
            "SELECT key_ref FROM devices WHERE home_id = ?1 AND id = ?2;",
            params![home_id.as_str(), device_id.as_str()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| StorageError::DeviceNotFound(device_id.to_string()))?;

    let new_ref = match old_key_ref.as_deref() {
        Some(raw) => SecretRef::from_stored(raw).next_generation(home_id, device_id),
        None => SecretRef::for_device(home_id, device_id, 1),
    };
    store.put(&new_ref, new_key)?;

    let db_result = (|| -> Result<(), StorageError> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE devices SET key_ref = ?1 WHERE home_id = ?2 AND id = ?3;",
            params![new_ref.as_str(), home_id.as_str(), device_id.as_str()],
        )?;
        if updated != 1 {
            return Err(StorageError::DeviceNotFound(device_id.to_string()));
        }
        tx.execute(
            "INSERT INTO audit_events (home_id, actor_id, action, target_id, outcome, created_ms)
             VALUES (?1, NULL, 'device.key_rotate', ?2, 'rotated', 0);",
            params![home_id.as_str(), device_id.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    })();

    if let Err(cause) = db_result {
        if let Err(cleanup_err) = store.delete(&new_ref) {
            return Err(StorageError::OrphanCleanupFailed {
                key_ref: new_ref.to_string(),
                cause: cause.to_string(),
                cleanup_error: format!("{cleanup_err:?}"),
            });
        }
        return Err(cause);
    }

    let old_key_retired = match old_key_ref.as_deref() {
        Some(raw) => store.delete(&SecretRef::from_stored(raw)).is_ok(),
        None => true,
    };

    Ok(KeyRotationResult {
        device_id: device_id.clone(),
        old_key_ref,
        new_key_ref: new_ref.to_string(),
        old_key_retired,
    })
}

fn ensure_home_exists(conn: &Connection, home_id: &HomeId) -> Result<(), StorageError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM homes WHERE id = ?1;",
            params![home_id.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(StorageError::HomeNotFound(home_id.to_string()));
    }
    Ok(())
}

fn find_device_by_vendor(
    conn: &Connection,
    home_id: &HomeId,
    vendor_id: &str,
) -> Result<Option<(DeviceId, Option<String>)>, StorageError> {
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT id, key_ref FROM devices WHERE home_id = ?1 AND vendor_id = ?2;",
            params![home_id.as_str(), vendor_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match row {
        Some((id_raw, key_ref)) => {
            let id = DeviceId::new(id_raw).map_err(|err| StorageError::Invariant {
                message: format!("invalid stored device_id: {err}"),
            })?;
            Ok(Some((id, key_ref)))
        }
        None => Ok(None),
    }
}

fn derive_device_id(home_id: &HomeId, vendor_id: &str) -> Result<DeviceId, StorageError> {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in home_id
        .as_str()
        .bytes()
        .chain(std::iter::once(0))
        .chain(vendor_id.bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    DeviceId::new(format!("dev_{hash:016x}")).map_err(|err| StorageError::Invariant {
        message: format!("failed to construct device id: {err}"),
    })
}
