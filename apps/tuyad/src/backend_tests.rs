use crate::backend::RealDaemon;
use crate::lan::LanPool;
use rustuya_core::crypto::TuyaCipher;
use rustuya_core::{CommandType, frame};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tuya_ipc::{AsyncIpcHandler, IpcRequest, PROTOCOL_VERSION};
use tuya_storage::{KeyringState, LocalKey, SecretRef, SecretStore, SecretStoreError};

pub(crate) const DEVICE_ID: &str = "01234567890123456789ab";
pub(crate) const LOCAL_KEY: &[u8; 16] = b"0123456789abcdef";
pub(crate) const HOME_ID: &str = "h_local_default";
static DB_SEQUENCE: AtomicU64 = AtomicU64::new(1);

pub(crate) struct LoopbackSecretStore {
    pub(crate) key: LocalKey,
}

impl SecretStore for LoopbackSecretStore {
    fn state(&self) -> KeyringState {
        KeyringState::Available
    }

    fn put(&self, _key_ref: &SecretRef, _secret: &LocalKey) -> Result<(), SecretStoreError> {
        Ok(())
    }

    fn get(&self, key_ref: &SecretRef) -> Result<Option<LocalKey>, SecretStoreError> {
        Ok((key_ref.as_str() == "keyring:test").then(|| self.key.clone()))
    }

    fn delete(&self, _key_ref: &SecretRef) -> Result<(), SecretStoreError> {
        Ok(())
    }
}

pub(crate) fn temp_db_path() -> (PathBuf, PathBuf) {
    let sequence = DB_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "tuyad-lan-status-{}-{sequence}.sqlite",
        std::process::id()
    ));
    std::fs::create_dir(&dir).expect("private test database directory is created");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
        .expect("private test directory permissions are set");
    (dir.clone(), dir.join("controller.sqlite"))
}

pub(crate) fn status_frame() -> Vec<u8> {
    let cipher = TuyaCipher::new(LOCAL_KEY).expect("synthetic device key is valid");
    let encrypted = cipher
        .ecb_encrypt(br#"{"dps":{"1":true}}"#)
        .expect("status payload encrypts");
    let mut body = 0_u32.to_be_bytes().to_vec();
    body.extend_from_slice(&encrypted);
    frame::pack_55aa(
        1,
        CommandType::DpQuery.code(),
        &body,
        frame::Integrity::Crc32,
    )
}

pub(crate) async fn serve_status_device(listener: TcpListener) {
    let Ok((mut stream, _)) = listener.accept().await else {
        return;
    };
    while read_request_frame(&mut stream).await.is_some() {
        if stream.write_all(&status_frame()).await.is_err() {
            break;
        }
    }
}

pub(crate) async fn read_request_frame(stream: &mut TcpStream) -> Option<u32> {
    let mut header = [0_u8; 16];
    if stream.read_exact(&mut header).await.is_err() {
        return None;
    }
    let payload_len = u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as usize;
    if payload_len > 65_536 {
        return None;
    }
    let mut payload = vec![0_u8; payload_len];
    if stream.read_exact(&mut payload).await.is_err() {
        return None;
    }
    Some(u32::from_be_bytes([
        header[8], header[9], header[10], header[11],
    ]))
}

#[tokio::test]
async fn status_refreshes_stale_channel_state_from_lan() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback listener binds");
    let port = listener.local_addr().expect("listener address").port();
    let server = tokio::spawn(serve_status_device(listener));
    let key = LocalKey::new(String::from_utf8(LOCAL_KEY.to_vec()).expect("valid test key"))
        .expect("test key is accepted");
    let (db_dir, db_path) = temp_db_path();
    let mut daemon = RealDaemon::open_at(&db_path, Arc::new(LoopbackSecretStore { key }))
        .expect("daemon opens with isolated database and secret store");
    daemon.lan_pool = LanPool::with_port(port);
    {
        let core = daemon.core.lock().expect("daemon state lock");
        core.conn
            .execute(
                "INSERT INTO devices (home_id, id, vendor_id, name, protocol, host_hint, key_ref)
                 VALUES (?1, 'dev_loopback', ?2, 'Loopback', '3.3', '127.0.0.1', 'keyring:test');",
                [HOME_ID, DEVICE_ID],
            )
            .expect("loopback device inserted");
        core.conn
            .execute(
                "INSERT INTO channels (home_id, id, device_id, name, kind, lan_dp, lan_verified)
                 VALUES (?1, 'ch_loopback', 'dev_loopback', 'Loopback switch', 'switch', 1, 1);",
                [HOME_ID],
            )
            .expect("verified switch inserted");
        core.conn
            .execute(
                "INSERT INTO observations (home_id, channel_id, value_json, source, revision, observed_ms)
                 VALUES (?1, 'ch_loopback', '{\"type\":\"bool\",\"value\":false}', 'lan', 1, 1);",
                [HOME_ID],
            )
            .expect("stale state inserted");
    }

    let request = IpcRequest {
        v: PROTOCOL_VERSION,
        id: "status_refresh".to_owned(),
        op: "status".to_owned(),
        home: Some(HOME_ID.to_owned()),
        device: None,
        channel: None,
        group: None,
        value: None,
        expected_revision: None,
        since_cursor: None,
        instance_id: None,
        payload: None,
    };
    let response = daemon.handle(&request).await;
    assert_eq!(
        response["data"]["channels"][0]["value_json"],
        "{\"type\":\"bool\",\"value\":true}"
    );

    daemon
        .lan_pool
        .evict(&format!("{HOME_ID}:dev_loopback"))
        .await;
    server.abort();
    let _ = server.await;
    drop(daemon);
    let _ = std::fs::remove_dir_all(db_dir);
}

#[tokio::test]
async fn channel_set_confirms_from_a_fresh_lan_report() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback listener binds");
    let port = listener.local_addr().expect("listener address").port();
    let server = tokio::spawn(serve_status_device(listener));
    let key = LocalKey::new(String::from_utf8(LOCAL_KEY.to_vec()).expect("valid test key"))
        .expect("test key is accepted");
    let (db_dir, db_path) = temp_db_path();
    let mut daemon = RealDaemon::open_at(&db_path, Arc::new(LoopbackSecretStore { key }))
        .expect("daemon opens with isolated database and secret store");
    daemon.lan_pool = LanPool::with_port(port);
    {
        let core = daemon.core.lock().expect("daemon state lock");
        core.conn
            .execute(
                "INSERT INTO devices (home_id, id, vendor_id, name, protocol, host_hint, key_ref)
                 VALUES (?1, 'dev_loopback', ?2, 'Loopback', '3.3', '127.0.0.1', 'keyring:test');",
                [HOME_ID, DEVICE_ID],
            )
            .expect("loopback device inserted");
        core.conn
            .execute(
                "INSERT INTO channels (home_id, id, device_id, name, kind, lan_dp, lan_verified)
                 VALUES (?1, 'ch_loopback', 'dev_loopback', 'Loopback switch', 'switch', 1, 1);",
                [HOME_ID],
            )
            .expect("verified switch inserted");
        core.conn
            .execute(
                "INSERT INTO observations (home_id, channel_id, value_json, source, revision, observed_ms)
                 VALUES (?1, 'ch_loopback', '{\"type\":\"bool\",\"value\":false}', 'lan', 1, 1);",
                [HOME_ID],
            )
            .expect("initial state inserted");
    }

    let request = IpcRequest {
        v: PROTOCOL_VERSION,
        id: "toggle_loopback".to_owned(),
        op: "channel.set".to_owned(),
        home: Some(HOME_ID.to_owned()),
        device: None,
        channel: Some("ch_loopback".to_owned()),
        group: None,
        value: Some(true),
        expected_revision: None,
        since_cursor: None,
        instance_id: None,
        payload: None,
    };
    let response = daemon.handle(&request).await;
    assert_eq!(response["status"], "confirmed");
    let observed: String = daemon
        .core
        .lock()
        .expect("daemon state lock")
        .conn
        .query_row(
            "SELECT value_json FROM observations WHERE home_id = ?1 AND channel_id = 'ch_loopback';",
            [HOME_ID],
            |row| row.get(0),
        )
        .expect("fresh state is persisted");
    assert_eq!(observed, "{\"type\":\"bool\",\"value\":true}");

    daemon
        .lan_pool
        .evict(&format!("{HOME_ID}:dev_loopback"))
        .await;
    server.abort();
    let _ = server.await;
    drop(daemon);
    let _ = std::fs::remove_dir_all(db_dir);
}
