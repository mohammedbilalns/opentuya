use rusqlite::Connection;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tuya_domain::HomeId;
use tuya_storage::{
    ImportIssueKind, ImportOutcome, KeyringState, LocalKey, MIGRATIONS, SecretRef, SecretStore,
    SecretStoreError, StorageError, UNLOCK_RETRY_ACTION, apply_migrations,
    check_sqlite_capabilities, configure_connection, enroll_import, ensure_local_owner_and_home,
    ensure_private_dir, parse_tinytuya_export, preview_device_removal, remove_device_local,
    replace_device_key,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "opentuya_enroll_test_{label}_{}_{nanos}_{seq}",
            std::process::id()
        ));
        ensure_private_dir(&path).expect("temp dir");
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct FakeSecretStore {
    locked: Mutex<bool>,
    items: Mutex<HashMap<String, LocalKey>>,
}

impl FakeSecretStore {
    fn set_locked(&self, locked: bool) {
        *self.locked.lock().expect("lock state") = locked;
    }

    fn len(&self) -> usize {
        self.items.lock().expect("lock items").len()
    }

    fn contains(&self, key_ref: &str) -> bool {
        self.items.lock().expect("lock items").contains_key(key_ref)
    }

    fn keys(&self) -> Vec<String> {
        self.items
            .lock()
            .expect("lock items")
            .keys()
            .cloned()
            .collect()
    }
}

impl SecretStore for FakeSecretStore {
    fn state(&self) -> KeyringState {
        if *self.locked.lock().expect("lock state") {
            KeyringState::Locked {
                retry_action: UNLOCK_RETRY_ACTION,
            }
        } else {
            KeyringState::Available
        }
    }

    fn put(&self, key_ref: &SecretRef, secret: &LocalKey) -> Result<(), SecretStoreError> {
        if *self.locked.lock().expect("lock state") {
            return Err(SecretStoreError::Locked {
                retry_action: UNLOCK_RETRY_ACTION,
            });
        }
        self.items
            .lock()
            .expect("lock items")
            .insert(key_ref.as_str().to_owned(), secret.clone());
        Ok(())
    }

    fn get(&self, key_ref: &SecretRef) -> Result<Option<LocalKey>, SecretStoreError> {
        if *self.locked.lock().expect("lock state") {
            return Err(SecretStoreError::Locked {
                retry_action: UNLOCK_RETRY_ACTION,
            });
        }
        Ok(self
            .items
            .lock()
            .expect("lock items")
            .get(key_ref.as_str())
            .cloned())
    }

    fn delete(&self, key_ref: &SecretRef) -> Result<(), SecretStoreError> {
        if *self.locked.lock().expect("lock state") {
            return Err(SecretStoreError::Locked {
                retry_action: UNLOCK_RETRY_ACTION,
            });
        }
        self.items
            .lock()
            .expect("lock items")
            .remove(key_ref.as_str());
        Ok(())
    }
}

fn setup_db(db_path: &std::path::Path) -> (Connection, HomeId) {
    let mut conn = Connection::open(db_path).expect("open db");
    configure_connection(&conn, true).expect("configure");
    check_sqlite_capabilities(&conn).expect("capabilities");
    apply_migrations(&conn, &MIGRATIONS).expect("migrate");
    let boot = ensure_local_owner_and_home(&mut conn, "UTC").expect("bootstrap");
    (conn, boot.home_id)
}

#[test]
fn parses_tinytuya_preview_masks_ids_and_reports_issues_per_device() {
    let raw = r#"[
        {"id":"syn_dev_alpha_1111","name":"Hall Switch","key":"canary_key_alpha_01","productKey":"syn_prod_aaaa","version":"3.5","ip":"192.0.2.10"},
        {"id":"syn_dev_alpha_1111","name":"Duplicate","key":"canary_key_dup_02"},
        {"id":"syn_dev_nokey_2222","name":"No Key"},
        "not-an-object",
        {"id":"syn_dev_beta_3333","name":"Balcony","key":"canary_key_beta_03","version":3.4}
    ]"#;
    let batch = parse_tinytuya_export(raw).expect("parse export");
    let preview = batch.preview();
    assert_eq!(preview.entries.len(), 2);
    assert_eq!(preview.entries[0].masked_vendor_id, "***1111");
    assert_eq!(
        preview.entries[0].masked_product_id.as_deref(),
        Some("***aaaa")
    );
    assert_eq!(preview.entries[1].masked_vendor_id, "***3333");
    assert_eq!(preview.entries[1].protocol.as_deref(), Some("3.4"));

    let rendered = preview.format_table();
    let debug = format!("{batch:?}");
    for secret in [
        "canary_key_alpha_01",
        "canary_key_dup_02",
        "canary_key_beta_03",
    ] {
        assert!(!rendered.contains(secret));
        assert!(!debug.contains(secret));
    }
    assert!(!rendered.contains("syn_dev_alpha_1111"));

    assert_eq!(preview.issues.len(), 3);
    assert_eq!(preview.issues[0].kind, ImportIssueKind::DuplicateVendorId);
    assert_eq!(preview.issues[1].kind, ImportIssueKind::MissingField);
    assert_eq!(preview.issues[2].kind, ImportIssueKind::MalformedEntry);
}

#[test]
fn requires_explicit_home_is_idempotent_and_stores_only_key_ref() {
    let tmp = TempDir::new("enroll");
    let db_path = tmp.path().join("tuyad.db");
    let (mut conn, home_id) = setup_db(&db_path);
    let store = FakeSecretStore::default();
    let secret = "canary_local_key_only_in_store";
    let raw = format!(
        r#"[{{"id":"syn_vendor_9999","name":"Test Module","key":"{secret}","version":"3.5"}}]"#
    );
    let batch = parse_tinytuya_export(&raw).expect("parse");

    assert!(matches!(
        enroll_import(&mut conn, &store, None, &batch),
        Err(StorageError::HomeSelectionRequired)
    ));
    assert_eq!(store.len(), 0);

    let first = enroll_import(&mut conn, &store, Some(&home_id), &batch).expect("first enroll");
    assert!(matches!(first.outcomes[0], ImportOutcome::Enrolled { .. }));
    assert_eq!(store.len(), 1);

    let second = enroll_import(&mut conn, &store, Some(&home_id), &batch).expect("repeat enroll");
    assert!(matches!(
        second.outcomes[0],
        ImportOutcome::AlreadyEnrolled { .. }
    ));
    assert_eq!(store.len(), 1);

    let device_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM devices;", [], |r| r.get(0))
        .expect("count devices");
    assert_eq!(device_count, 1);

    let stored_ref: String = conn
        .query_row("SELECT key_ref FROM devices;", [], |r| r.get(0))
        .expect("read key_ref");
    assert!(stored_ref.starts_with("keyring:"));
    assert!(!stored_ref.contains(secret));

    let db_bytes = fs::read(&db_path).expect("read sqlite bytes");
    assert!(
        !String::from_utf8_lossy(&db_bytes).contains(secret),
        "raw local key must never appear in SQLite file"
    );
}

#[test]
fn cleans_up_orphaned_credential_when_db_commit_fails() {
    let tmp = TempDir::new("orphan");
    let (mut conn, home_id) = setup_db(&tmp.path().join("tuyad.db"));
    conn.execute_batch(
        "CREATE TRIGGER fail_device_insert BEFORE INSERT ON devices
         BEGIN SELECT RAISE(ABORT, 'simulated db failure'); END;",
    )
    .expect("create trigger");

    let store = FakeSecretStore::default();
    let batch = parse_tinytuya_export(
        r#"[{"id":"syn_fail_0001","name":"Fail Mod","key":"canary_orphan_key"}]"#,
    )
    .expect("parse");

    assert!(enroll_import(&mut conn, &store, Some(&home_id), &batch).is_err());
    assert_eq!(store.len(), 0, "orphaned credential must be deleted");
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM devices;", [], |r| r.get(0))
        .expect("count devices");
    assert_eq!(count, 0);
}

#[test]
fn locked_keyring_fails_with_retry_action_and_no_plaintext_fallback() {
    let tmp = TempDir::new("locked");
    let db_path = tmp.path().join("tuyad.db");
    let (mut conn, home_id) = setup_db(&db_path);
    let store = FakeSecretStore::default();
    store.set_locked(true);
    let secret = "canary_locked_key";
    let batch = parse_tinytuya_export(&format!(
        r#"[{{"id":"syn_lock_0001","name":"Locked Mod","key":"{secret}"}}]"#
    ))
    .expect("parse");

    let err = enroll_import(&mut conn, &store, Some(&home_id), &batch).expect_err("must fail");
    assert!(matches!(
        err,
        StorageError::KeyringLocked { retry_action } if !retry_action.is_empty()
    ));
    let db_bytes = fs::read(&db_path).expect("read db");
    assert!(!String::from_utf8_lossy(&db_bytes).contains(secret));

    // Unlock and retry succeeds cleanly.
    store.set_locked(false);
    let report = enroll_import(&mut conn, &store, Some(&home_id), &batch).expect("retry");
    assert!(matches!(report.outcomes[0], ImportOutcome::Enrolled { .. }));
    assert_eq!(store.len(), 1);
}

#[test]
fn detects_changed_key_and_preserves_verified_identity_on_authorized_rotation() {
    let tmp = TempDir::new("rotate");
    let (mut conn, home_id) = setup_db(&tmp.path().join("tuyad.db"));
    let store = FakeSecretStore::default();

    let orig_batch = parse_tinytuya_export(
        r#"[{"id":"syn_rot_0001","name":"Porch Module","key":"canary_old_key"}]"#,
    )
    .expect("parse orig");
    let first = enroll_import(&mut conn, &store, Some(&home_id), &orig_batch).expect("enroll");
    let ImportOutcome::Enrolled { device_id, .. } = &first.outcomes[0] else {
        panic!("expected Enrolled");
    };
    let old_ref = store.keys().pop().expect("old ref");

    // Mark a channel verified on this device.
    conn.execute(
        "INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified)
         VALUES (?1,'ch_1',?2,'Porch','switch',1,1);",
        rusqlite::params![home_id.as_str(), device_id.as_str()],
    )
    .expect("add verified channel");

    let rotated_batch = parse_tinytuya_export(
        r#"[{"id":"syn_rot_0001","name":"Porch Module","key":"canary_new_key"}]"#,
    )
    .expect("parse rotated");
    let detected = enroll_import(&mut conn, &store, Some(&home_id), &rotated_batch)
        .expect("detect key change");
    assert!(matches!(
        &detected.outcomes[0],
        ImportOutcome::KeyChangeDetected { device_id: seen, .. } if seen == device_id
    ));
    // Old credential stays untouched until authorized replacement.
    assert!(store.contains(&old_ref));

    let new_key = LocalKey::new("canary_new_key".to_owned()).expect("new key");
    assert!(matches!(
        replace_device_key(&mut conn, &store, &home_id, device_id, &new_key, false),
        Err(StorageError::KeyReplacementUnauthorized)
    ));

    let rotation =
        replace_device_key(&mut conn, &store, &home_id, device_id, &new_key, true).expect("rotate");
    assert!(rotation.old_key_retired);
    assert!(!store.contains(&old_ref));
    assert!(store.contains(&rotation.new_key_ref));
    assert_eq!(store.len(), 1);

    let still_verified: i64 = conn
        .query_row(
            "SELECT lan_verified FROM channels WHERE home_id = ?1 AND id = 'ch_1';",
            [home_id.as_str()],
            |r| r.get(0),
        )
        .expect("check verified channel");
    assert_eq!(still_verified, 1);
}

#[test]
fn previews_and_executes_local_removal_leaving_vendor_pairing_intact() {
    let tmp = TempDir::new("remove");
    let (mut conn, home_id) = setup_db(&tmp.path().join("tuyad.db"));
    let store = FakeSecretStore::default();
    let batch = parse_tinytuya_export(
        r#"[{"id":"syn_rem_0001","name":"Guest Module","key":"canary_rem_key"}]"#,
    )
    .expect("parse");
    let enrolled = enroll_import(&mut conn, &store, Some(&home_id), &batch).expect("enroll");
    let ImportOutcome::Enrolled { device_id, .. } = &enrolled.outcomes[0] else {
        panic!("expected Enrolled");
    };

    conn.execute_batch(&format!(
        "INSERT INTO users VALUES ('u_guest','Guest','idp','guest');
         INSERT INTO members VALUES ('{}','u_guest','guest',NULL);
         INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified)
           VALUES ('{}','ch_r1','{}','Lamp','switch',1,1);
         INSERT INTO channel_groups VALUES ('{}','grp_night','Night Lights');
         INSERT INTO group_channels VALUES ('{}','grp_night','ch_r1');
         INSERT INTO grants VALUES ('{}','u_guest','ch_r1','control');",
        home_id.as_str(),
        home_id.as_str(),
        device_id.as_str(),
        home_id.as_str(),
        home_id.as_str(),
        home_id.as_str()
    ))
    .expect("seed relations");

    let preview = preview_device_removal(&conn, &home_id, device_id).expect("preview");
    assert_eq!(preview.channel_count, 1);
    assert_eq!(preview.affected_groups.len(), 1);
    assert_eq!(preview.affected_groups[0].name, "Night Lights");
    assert_eq!(preview.affected_grants, 1);
    assert_eq!(preview.affected_schedules, 0);
    assert!(preview.vendor_pairing_preserved);

    assert!(matches!(
        remove_device_local(&mut conn, &store, &home_id, device_id, false),
        Err(StorageError::ConfirmationRequired)
    ));

    let removed =
        remove_device_local(&mut conn, &store, &home_id, device_id, true).expect("remove");
    assert!(removed.credential_deleted);
    assert!(removed.vendor_pairing_preserved);
    assert_eq!(store.len(), 0);

    let remaining_devices: i64 = conn
        .query_row("SELECT COUNT(*) FROM devices;", [], |r| r.get(0))
        .expect("devices");
    let remaining_grants: i64 = conn
        .query_row("SELECT COUNT(*) FROM grants;", [], |r| r.get(0))
        .expect("grants");
    let audit_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE action = 'device.remove_local';",
            [],
            |r| r.get(0),
        )
        .expect("audit");
    assert_eq!((remaining_devices, remaining_grants, audit_rows), (0, 0, 1));
}
