use rusqlite::Connection;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tuya_domain::{ChannelId, HomeId, UserId};
use tuya_storage::{
    BUSY_TIMEOUT_MS, DbWorker, MIGRATIONS, Migration, SCHEMA_VERSION, StorageError, XdgPaths,
    apply_migrations, check_sqlite_capabilities, configure_connection, ensure_private_dir,
    prepare_private_db_file, verify_private_dir, verify_private_file,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "opentuya_storage_test_{label}_{}_{nanos}_{seq}",
            std::process::id()
        ));
        ensure_private_dir(&path).expect("create temp dir");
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

fn open_migrated_memory() -> Connection {
    let conn = Connection::open_in_memory().expect("open memory db");
    configure_connection(&conn, false).expect("configure connection");
    check_sqlite_capabilities(&conn).expect("capabilities");
    assert_eq!(
        apply_migrations(&conn, &MIGRATIONS).expect("migrate"),
        SCHEMA_VERSION
    );
    conn
}

#[test]
fn xdg_paths_and_private_permissions_are_enforced() {
    let tmp = TempDir::new("xdg");
    let vars: HashMap<&str, PathBuf> = HashMap::from([
        ("HOME", tmp.path().to_path_buf()),
        ("XDG_RUNTIME_DIR", tmp.path().join("run")),
    ]);
    let paths = XdgPaths::from_lookup(|key| vars.get(key).cloned()).expect("resolve xdg");
    assert_eq!(paths.config_dir, tmp.path().join(".config/tuyad"));
    assert_eq!(paths.data_dir, tmp.path().join(".local/share/tuyad"));
    assert_eq!(paths.runtime_dir, Some(tmp.path().join("run/tuyad")));

    paths.ensure_private_dirs().expect("create private dirs");
    prepare_private_db_file(&paths.db_path).expect("create private db");
    assert_eq!(
        fs::symlink_metadata(&paths.data_dir)
            .expect("dir meta")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::symlink_metadata(&paths.db_path)
            .expect("db meta")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    // Reject group/world-accessible directory or file.
    let loose_dir = tmp.path().join("loose_dir");
    fs::create_dir(&loose_dir).expect("mkdir");
    fs::set_permissions(&loose_dir, fs::Permissions::from_mode(0o755)).expect("chmod");
    assert!(matches!(
        verify_private_dir(&loose_dir),
        Err(StorageError::InsecurePermissions { .. })
    ));

    let loose_file = tmp.path().join("loose.db");
    fs::write(&loose_file, b"").expect("write");
    fs::set_permissions(&loose_file, fs::Permissions::from_mode(0o644)).expect("chmod");
    assert!(matches!(
        verify_private_file(&loose_file),
        Err(StorageError::InsecurePermissions { .. })
    ));

    // Reject symlinks and relative XDG paths.
    let link = tmp.path().join("db_link");
    std::os::unix::fs::symlink(&paths.db_path, &link).expect("symlink");
    assert!(matches!(
        verify_private_file(&link),
        Err(StorageError::SymlinkRejected { .. })
    ));
    assert!(matches!(
        XdgPaths::from_lookup(|key| match key {
            "HOME" => Some(tmp.path().to_path_buf()),
            "XDG_DATA_HOME" => Some(PathBuf::from("relative/path")),
            _ => None,
        }),
        Err(StorageError::RelativeXdgPath {
            var: "XDG_DATA_HOME",
            ..
        })
    ));
}

#[test]
fn disk_worker_verifies_pragmas_and_bootstraps_once() {
    let tmp = TempDir::new("worker");
    let db_path = tmp.path().join("data/tuyad.db");

    let worker1 = DbWorker::open_at(&db_path, "Asia/Kolkata", 8).expect("first open");
    assert_eq!(worker1.schema_version().expect("version"), SCHEMA_VERSION);
    assert!(worker1.foreign_keys_enabled().expect("fk"));
    assert_eq!(
        worker1.busy_timeout_ms().expect("timeout"),
        i64::from(BUSY_TIMEOUT_MS)
    );
    assert_eq!(
        worker1
            .journal_mode()
            .expect("journal")
            .to_ascii_lowercase(),
        "wal"
    );
    let first = worker1.initial_bootstrap().clone();
    assert_eq!(worker1.bootstrap("Asia/Kolkata").expect("repeat"), first);
    worker1.close().expect("close first");

    let worker2 = DbWorker::open_at(&db_path, "Asia/Kolkata", 8).expect("second open");
    assert_eq!(worker2.initial_bootstrap(), &first);
    worker2.close().expect("close second");

    let conn = Connection::open(&db_path).expect("inspect db");
    let users: i64 = conn
        .query_row("SELECT COUNT(*) FROM users;", [], |r| r.get(0))
        .expect("count users");
    let homes: i64 = conn
        .query_row("SELECT COUNT(*) FROM homes;", [], |r| r.get(0))
        .expect("count homes");
    let members: i64 = conn
        .query_row("SELECT COUNT(*) FROM members;", [], |r| r.get(0))
        .expect("count members");
    assert_eq!((users, homes, members), (1, 1, 0));
}

#[test]
fn schema_constraints_reject_invalid_data_and_cross_home_rooms() {
    let conn = open_migrated_memory();
    conn.execute_batch(
        "INSERT INTO users VALUES ('u1','Owner','local://tuyad','owner');
         INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h1','H1','UTC','u1');
         INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h2','H2','UTC','u1');
         INSERT INTO rooms VALUES ('h1','r1','Hall');
         INSERT INTO rooms VALUES ('h2','r2','Porch');
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','d1','v1','Dev1');
         INSERT INTO channels (home_id,id,device_id,room_id,name,kind,lan_dp,lan_verified)
           VALUES ('h1','c1','d1','r1','Light 1','switch',1,1);",
    )
    .expect("seed valid rows");

    // Duplicate vendor_id within same home.
    assert!(
        conn.execute(
            "INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','d2','v1','Dup');",
            [],
        )
        .is_err()
    );
    // Duplicate LAN DP on same device.
    assert!(
        conn.execute(
            "INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp) VALUES ('h1','c2','d1','Dup','switch',1);",
            [],
        )
        .is_err()
    );
    // Invalid JSON in observations and commands.
    assert!(
        conn.execute(
            "INSERT INTO observations VALUES ('h1','c1','{not-json','lan',1,1000);",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO commands (home_id,actor_id,request_id,channel_id,desired_json,status,created_ms)
             VALUES ('h1','u1','req1','c1','{bad','pending',1000);",
            [],
        )
        .is_err()
    );
    // Invalid role in members and invitations.
    assert!(
        conn.execute("INSERT INTO members VALUES ('h1','u1','owner',NULL);", [],)
            .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO invitations (home_id,id,issuer_id,role,token_digest,expires_ms)
             VALUES ('h1','inv1','u1','superuser',X'0102',2000);",
            [],
        )
        .is_err()
    );
    // Cross-home room assignment rejected by composite foreign key.
    assert!(
        conn.execute(
            "INSERT INTO channels (home_id,id,device_id,room_id,name,kind,lan_dp)
             VALUES ('h1','c_cross','d1','r2','Bad','switch',2);",
            [],
        )
        .is_err()
    );
}

#[test]
fn authorized_channels_enforces_roles_grants_expiry_revocation_and_isolation() {
    let tmp = TempDir::new("authz");
    let db_path = tmp.path().join("tuyad.db");
    let worker = DbWorker::open_at(&db_path, "UTC", 16).expect("open worker");
    let h1 = HomeId::new("h1").expect("h1");
    let owner = UserId::new("u_owner").expect("owner");
    let admin = UserId::new("u_admin").expect("admin");
    let member = UserId::new("u_member").expect("member");
    let guest = UserId::new("u_guest").expect("guest");
    let outsider = UserId::new("u_other").expect("outsider");

    {
        let conn = Connection::open(&db_path).expect("seed conn");
        configure_connection(&conn, true).expect("configure seed");
        conn.execute_batch(
            "INSERT INTO users VALUES ('u_owner','Owner','local://tuyad','u_owner');
             INSERT INTO users VALUES ('u_admin','Admin','idp','admin');
             INSERT INTO users VALUES ('u_member','Member','idp','member');
             INSERT INTO users VALUES ('u_guest','Guest','idp','guest');
             INSERT INTO users VALUES ('u_other','Other','idp','other');
             INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h1','H1','UTC','u_owner');
             INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h2','H2','UTC','u_other');
             INSERT INTO members VALUES ('h1','u_admin','admin',NULL);
             INSERT INTO members VALUES ('h1','u_member','member',NULL);
             INSERT INTO members VALUES ('h1','u_guest','guest',5000);
             INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','d1','v1','D1');
             INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h2','d1','v2','D2');
             INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified) VALUES
               ('h1','c1','d1','Alpha','switch',1,1),
               ('h1','c2','d1','Beta','switch',2,1),
               ('h1','c3','d1','Gamma','switch',3,1),
               ('h2','c1','d1','Secret','switch',1,1);
             INSERT INTO observations VALUES ('h1','c1','true','lan',3,4000);
             INSERT INTO grants VALUES ('h1','u_guest','c1','view');
             INSERT INTO grants VALUES ('h1','u_guest','c2','control');",
        )
        .expect("seed authz data");
    }

    let c1 = ChannelId::new("c1").expect("c1");
    let c2 = ChannelId::new("c2").expect("c2");
    let c3 = ChannelId::new("c3").expect("c3");

    for user in [&owner, &admin, &member] {
        let rows = worker
            .authorized_channels(h1.clone(), user.clone(), 4_000)
            .expect("query");
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.may_control));
        assert_eq!(rows[0].value_json.as_deref(), Some("true"));
        assert!(rows[1].value_json.is_none());
    }

    // Guest before expiry sees view on c1, control on c2, and nothing on c3.
    let guest_rows = worker
        .authorized_channels(h1.clone(), guest.clone(), 4_999)
        .expect("guest before expiry");
    assert_eq!(guest_rows.len(), 2);
    assert_eq!((&guest_rows[0].id, guest_rows[0].may_control), (&c1, false));
    assert_eq!((&guest_rows[1].id, guest_rows[1].may_control), (&c2, true));
    assert!(guest_rows.iter().all(|r| r.id != c3));

    // Expiry takes effect immediately at now_ms == expires_ms.
    assert!(
        worker
            .authorized_channels(h1.clone(), guest.clone(), 5_000)
            .expect("guest expired")
            .is_empty()
    );
    // Cross-home outsider sees nothing in h1.
    assert!(
        worker
            .authorized_channels(h1.clone(), outsider, 4_000)
            .expect("outsider")
            .is_empty()
    );

    // Revoking membership cascades grants and immediately removes access.
    {
        let conn = Connection::open(&db_path).expect("revoke conn");
        configure_connection(&conn, true).expect("configure revoke");
        conn.execute(
            "DELETE FROM members WHERE home_id = 'h1' AND user_id = 'u_guest';",
            [],
        )
        .expect("revoke guest");
        let remaining_grants: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM grants WHERE user_id = 'u_guest';",
                [],
                |r| r.get(0),
            )
            .expect("count grants");
        assert_eq!(remaining_grants, 0);
    }
    assert!(
        worker
            .authorized_channels(h1, guest, 4_000)
            .expect("guest revoked")
            .is_empty()
    );
    worker.close().expect("close worker");
}

#[test]
fn failed_migration_rolls_back_and_newer_schema_is_refused() {
    let conn = open_migrated_memory();
    let broken_v6 = Migration {
        version: 6,
        sql: "CREATE TABLE partial_v6 (id TEXT PRIMARY KEY) STRICT;
              THIS IS INVALID SQL;",
    };
    let set = [
        MIGRATIONS[0],
        MIGRATIONS[1],
        MIGRATIONS[2],
        MIGRATIONS[3],
        MIGRATIONS[4],
        broken_v6,
    ];
    assert!(apply_migrations(&conn, &set).is_err());

    let version: u32 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, SCHEMA_VERSION);
    let partial_exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'partial_v6';",
            [],
            |r| r.get(0),
        )
        .expect("check sqlite_master");
    assert_eq!(partial_exists, 0);

    // Refuse a database whose user_version is newer than supported.
    conn.execute_batch("PRAGMA user_version = 99;")
        .expect("bump version");
    assert!(matches!(
        apply_migrations(&conn, &MIGRATIONS),
        Err(StorageError::NewerSchema {
            found: 99,
            supported: 5
        })
    ));
}

#[test]
fn upgrades_populated_v1_to_v2_and_filters_favourites_after_permission_changes() {
    let conn = Connection::open_in_memory().expect("open memory db");
    configure_connection(&conn, false).expect("configure");
    check_sqlite_capabilities(&conn).expect("capabilities");
    assert_eq!(apply_migrations(&conn, &MIGRATIONS[..1]).expect("v1"), 1);

    conn.execute_batch(
        "INSERT INTO users VALUES ('u_owner','Owner','local://tuyad','owner');
         INSERT INTO users VALUES ('u_guest','Guest','idp','guest');
         INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h1','H1','UTC','u_owner');
         INSERT INTO members VALUES ('h1','u_guest','guest',NULL);
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','d1','v1','Dev1');
         INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified) VALUES
           ('h1','c1','d1','Porch','switch',1,1),
           ('h1','c2','d1','Hall','switch',2,1);
         INSERT INTO grants VALUES ('h1','u_guest','c1','control');
         INSERT INTO grants VALUES ('h1','u_guest','c2','view');",
    )
    .expect("seed v1");

    // Forward-migrate populated v1 DB to latest (v3) and verify existing data stays intact.
    assert_eq!(
        apply_migrations(&conn, &MIGRATIONS).expect("v3"),
        SCHEMA_VERSION
    );

    let h1 = HomeId::new("h1").expect("h1");
    let guest = UserId::new("u_guest").expect("guest");
    let c1 = ChannelId::new("c1").expect("c1");
    let c2 = ChannelId::new("c2").expect("c2");
    tuya_storage::set_favourite(&conn, &h1, &guest, &c1, 0).expect("fav c1");
    tuya_storage::set_favourite(&conn, &h1, &guest, &c2, 1).expect("fav c2");

    let before =
        tuya_storage::list_authorized_favourites(&conn, &h1, &guest, 1_000).expect("before");
    assert_eq!(before.len(), 2);

    // Revoke c2 grant: favourite disappears immediately on read.
    conn.execute(
        "DELETE FROM grants WHERE home_id = 'h1' AND user_id = 'u_guest' AND channel_id = 'c2';",
        [],
    )
    .expect("revoke c2");
    let after = tuya_storage::list_authorized_favourites(&conn, &h1, &guest, 1_000).expect("after");
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, c1);

    // Persist and read back desktop preferences.
    let prefs = tuya_storage::UserPreferences {
        user_id: guest.clone(),
        theme: tuya_storage::ThemeMode::Dark,
        high_contrast: true,
        last_home_id: Some(h1),
        updated_ms: 2_000,
    };
    tuya_storage::save_user_preferences(&conn, &prefs).expect("save prefs");
    assert_eq!(
        tuya_storage::get_user_preferences(&conn, &guest).expect("get prefs"),
        Some(prefs)
    );
}

#[test]
fn stores_lan_and_cloud_verification_independently() {
    let conn = open_migrated_memory();
    conn.execute_batch(
        "INSERT INTO users VALUES ('u1','Owner','local://tuyad','owner');
         INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h1','H1','UTC','u1');
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','d1','v1','Dev1');
         INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,cloud_code,lan_verified,cloud_verified)
           VALUES ('h1','c1','d1','Light 1','switch',1,'switch_1',0,0);",
    )
    .expect("seed channel");

    let h1 = HomeId::new("h1").expect("h1");
    let c1 = ChannelId::new("c1").expect("c1");
    tuya_storage::set_channel_lan_verified(&conn, &h1, &c1, true).expect("verify lan");
    let v = tuya_storage::get_channel_verification(&conn, &h1, &c1).expect("read");
    assert!(v.lan_verified);
    assert!(!v.cloud_verified);

    tuya_storage::set_channel_cloud_verified(&conn, &h1, &c1, true).expect("verify cloud");
    tuya_storage::set_channel_lan_verified(&conn, &h1, &c1, false).expect("unverify lan");
    let v2 = tuya_storage::get_channel_verification(&conn, &h1, &c1).expect("read 2");
    assert!(!v2.lan_verified);
    assert!(v2.cloud_verified);
}
