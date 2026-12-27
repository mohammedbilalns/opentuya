use super::*;
use crate::backend_tests::{
    DEVICE_ID, HOME_ID, LOCAL_KEY, LoopbackSecretStore, read_request_frame, status_frame,
    temp_db_path,
};
use crate::lan::LanPool;
use rustuya_core::crypto::TuyaCipher;
use rustuya_core::{CommandType, frame};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tuya_ipc::{AsyncIpcHandler, PROTOCOL_VERSION};
use tuya_storage::LocalKey;

const ON: &str = r#"{"type":"bool","value":true}"#;
const OFF: &str = r#"{"type":"bool","value":false}"#;

fn daemon_with_port(port: u16) -> (RealDaemon, PathBuf) {
    let key =
        LocalKey::new(String::from_utf8(LOCAL_KEY.to_vec()).expect("valid key")).expect("accepted");
    let (dir, db_path) = temp_db_path();
    let mut daemon =
        RealDaemon::open_at(&db_path, Arc::new(LoopbackSecretStore { key })).expect("daemon opens");
    daemon.lan_pool = LanPool::with_port(port);
    (daemon, dir)
}

fn request(op: &str) -> IpcRequest {
    IpcRequest {
        v: PROTOCOL_VERSION,
        id: op.replace('.', "_"),
        op: op.to_owned(),
        home: Some(HOME_ID.to_owned()),
        device: None,
        channel: None,
        group: None,
        value: None,
        expected_revision: None,
        since_cursor: None,
        instance_id: None,
        payload: None,
    }
}

fn report(payload: &[u8]) -> Vec<u8> {
    let cipher = TuyaCipher::new(LOCAL_KEY).expect("synthetic device key accepted");
    let encrypted = cipher.ecb_encrypt(payload).expect("fixture encrypts");
    let mut body = 0_u32.to_be_bytes().to_vec();
    body.extend_from_slice(&encrypted);
    frame::pack_55aa(
        1,
        CommandType::DpQuery.code(),
        &body,
        frame::Integrity::Crc32,
    )
}

async fn fast_device(listener: TcpListener) {
    let (mut stream, _) = listener.accept().await.expect("fast device connects");
    let mut on = true;
    while let Some(command) = read_request_frame(&mut stream).await {
        if command == CommandType::Control.code() {
            on = false;
        }
        let status = if on {
            status_frame()
        } else {
            report(br#"{"dps":{"1":false}}"#)
        };
        if stream.write_all(&status).await.is_err() {
            break;
        }
    }
}

async fn observed_fast(daemon: &RealDaemon) -> String {
    daemon
        .with_core(|core| {
            core.conn.query_row(
        "SELECT value_json FROM observations WHERE home_id = ?1 AND channel_id = 'ch_fast';",
        [HOME_ID], |row| row.get(0),
    )
        })
        .await
        .expect("database available")
        .expect("fixture observation present")
}

#[tokio::test]
async fn status_commits_fast_device_before_slow_device_and_pending_discovery_finish() {
    let fast = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fast loopback binds");
    let port = fast.local_addr().expect("fast socket address").port();
    let slow = TcpListener::bind(("127.0.0.2", port))
        .await
        .expect("slow loopback binds");
    let (daemon, dir) = daemon_with_port(port);
    daemon.with_core(|core| {
        for (id, vendor_id, host) in [
            ("dev_fast", DEVICE_ID, Some("127.0.0.1")),
            ("dev_slow", "11234567890123456789ab", Some("127.0.0.2")),
            ("dev_missing", "21234567890123456789ab", None),
        ] {
            core.conn.execute(
                "INSERT INTO devices (home_id, id, vendor_id, name, protocol, host_hint, key_ref)
                 VALUES (?1, ?2, ?3, ?2, '3.3', ?4, 'keyring:test');",
                rusqlite::params![HOME_ID, id, vendor_id, host],
            ).expect("insert fixture device");
        }
        core.conn.execute(
            "INSERT INTO channels (home_id, id, device_id, name, kind, lan_dp, lan_verified)
             VALUES (?1, 'ch_fast', 'dev_fast', 'Fast', 'switch', 1, 1);",
            [HOME_ID],
        ).expect("insert verified switch");
        core.conn.execute(
            "INSERT INTO observations (home_id, channel_id, value_json, source, revision, observed_ms)
             VALUES (?1, 'ch_fast', ?2, 'lan', 1, 1);",
            [HOME_ID, OFF],
        ).expect("insert stale observation");
    }).await.expect("database available");

    let (allow_scan, scan_wait) = oneshot::channel();
    let (scan_started, scan_ready) = oneshot::channel();
    let scans = daemon.discovery.clone();
    let scan = tokio::spawn(async move {
        scans
            .join_scan(async move {
                scan_started.send(()).expect("test waits for scan");
                scan_wait.await.expect("test releases scan");
                Ok(Arc::from([]))
            })
            .await
    });
    scan_ready.await.expect("one scan is already in progress");

    let (allow_slow, slow_wait) = oneshot::channel();
    let (slow_started, slow_ready) = oneshot::channel();
    let slow_server = tokio::spawn(async move {
        let (mut stream, _) = slow.accept().await.expect("slow loopback connects");
        read_request_frame(&mut stream)
            .await
            .expect("slow device receives query");
        slow_started.send(()).expect("test waits for slow device");
        slow_wait.await.expect("test releases slow device");
        stream
            .write_all(&status_frame())
            .await
            .expect("slow device sends report");
        while read_request_frame(&mut stream).await.is_some() {}
    });
    let fast_server = tokio::spawn(fast_device(fast));
    let status_daemon = daemon.clone();
    let status = tokio::spawn(async move { status_daemon.handle(&request("status")).await });

    tokio::time::timeout(Duration::from_secs(2), async {
        slow_ready.await.expect("slow query starts concurrently");
        while observed_fast(&daemon).await != ON {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fast report is committed while scan and slow report are pending");
    assert!(!status.is_finished());
    let mut toggle = request("channel.set");
    toggle.channel = Some("ch_fast".to_owned());
    toggle.value = Some(false);
    let response = daemon.handle(&toggle).await;
    assert_eq!(response["status"], "confirmed", "{response}");
    assert_eq!(observed_fast(&daemon).await, OFF);
    allow_slow.send(()).expect("slow device still waiting");
    allow_scan.send(()).expect("scan still pending");
    let status = status.await.expect("status task completed");
    assert_eq!(status["data"]["channels"][0]["value_json"], OFF);
    assert_eq!(observed_fast(&daemon).await, OFF);
    scan.await
        .expect("scan task completes")
        .expect("shared scan succeeds");
    for device in ["dev_fast", "dev_slow"] {
        daemon.lan_pool.evict(&format!("{HOME_ID}:{device}")).await;
    }
    for server in [fast_server, slow_server] {
        server.abort();
        let _ = server.await;
    }
    drop(daemon);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn probe_rolls_back_channels_observations_and_last_seen_if_one_write_fails() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback binds");
    let port = listener.local_addr().expect("socket address").port();
    let (daemon, dir) = daemon_with_port(port);
    daemon
        .with_core(|core| {
            core.conn.execute(
            "INSERT INTO devices (home_id, id, vendor_id, name, protocol, host_hint, key_ref)
             VALUES (?1, 'dev_probe', ?2, 'Probe', '3.3', '127.0.0.1', 'keyring:test');",
            [HOME_ID, DEVICE_ID],
        ).expect("insert probe target");
            core.conn
                .execute_batch(
                    "CREATE TRIGGER fail_second_observation BEFORE INSERT ON observations
             WHEN NEW.channel_id = 'dev_probe_dp2'
             BEGIN SELECT RAISE(ABORT, 'fixture storage failure'); END;",
                )
                .expect("install failure fixture");
        })
        .await
        .expect("database available");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("probe connects");
        read_request_frame(&mut stream)
            .await
            .expect("probe sends query");
        stream
            .write_all(&report(br#"{"dps":{"1":true,"2":false}}"#))
            .await
            .expect("device replies");
        while read_request_frame(&mut stream).await.is_some() {}
    });
    let mut probe = request("device.probe");
    probe.device = Some("dev_probe".to_owned());
    let response = daemon.handle(&probe).await;
    assert_eq!(response["event"], "error");
    assert_eq!(response["code"], "internal_error");
    daemon.with_core(|core| {
        let state: (u32, u32, Option<i64>) = core.conn.query_row(
            "SELECT (SELECT count(*) FROM channels), (SELECT count(*) FROM observations), last_seen_ms
             FROM devices WHERE home_id = ?1 AND id = 'dev_probe';",
            [HOME_ID], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).expect("read probe state");
        assert_eq!(state, (0, 0, None));
    }).await.expect("database available");
    daemon.lan_pool.evict(&format!("{HOME_ID}:dev_probe")).await;
    server.abort();
    let _ = server.await;
    drop(daemon);
    let _ = std::fs::remove_dir_all(dir);
}
