use crate::backend::RealDaemon;
use crate::backend_tests::{
    DEVICE_ID, HOME_ID, LOCAL_KEY, LoopbackSecretStore, read_request_frame, status_frame,
    temp_db_path,
};
use crate::lan::LanPool;
use rustuya_core::crypto::TuyaCipher;
use rustuya_core::{CommandType, frame};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tuya_ipc::{AsyncIpcHandler, IpcRequest, PROTOCOL_VERSION};
use tuya_storage::LocalKey;

async fn serve_group_devices(listener: TcpListener) {
    let barrier = Arc::new(Barrier::new(2));
    let mut sessions = JoinSet::new();
    for _ in 0..2 {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        sessions.spawn(serve_group_device(stream, Arc::clone(&barrier)));
    }
    while sessions.join_next().await.is_some() {}
}

async fn serve_group_device(mut stream: TcpStream, barrier: Arc<Barrier>) {
    let mut waited_for_peer = false;
    while let Some(command) = read_request_frame(&mut stream).await {
        if command == CommandType::Control.code() && !waited_for_peer {
            barrier.wait().await;
            waited_for_peer = true;
        }
        if stream.write_all(&status_frame()).await.is_err() {
            break;
        }
    }
}

#[tokio::test]
async fn group_dispatches_to_both_devices_before_waiting_for_reports() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback listener binds");
    let port = listener.local_addr().expect("listener address").port();
    let server = tokio::spawn(serve_group_devices(listener));
    let key = LocalKey::new(String::from_utf8(LOCAL_KEY.to_vec()).expect("valid test key"))
        .expect("test key is accepted");
    let (db_dir, db_path) = temp_db_path();
    let mut daemon = RealDaemon::open_at(&db_path, Arc::new(LoopbackSecretStore { key }))
        .expect("daemon opens with isolated database and secret store");
    daemon.lan_pool = LanPool::with_port(port);
    daemon.with_core(|core| {
        for (device_id, vendor_id, channel_id) in [
            ("dev_one", DEVICE_ID, "ch_one"),
            ("dev_two", "11234567890123456789ab", "ch_two"),
        ] {
            core.conn
                .execute(
                    "INSERT INTO devices (home_id, id, vendor_id, name, protocol, host_hint, key_ref)
                     VALUES (?1, ?2, ?3, ?2, '3.3', '127.0.0.1', 'keyring:test');",
                    [HOME_ID, device_id, vendor_id],
                )
                .expect("test device inserted");
            core.conn
                .execute(
                    "INSERT INTO channels (home_id, id, device_id, name, kind, lan_dp, lan_verified)
                     VALUES (?1, ?2, ?3, ?2, 'switch', 1, 1);",
                    [HOME_ID, channel_id, device_id],
                )
                .expect("verified test channel inserted");
        }
        core.conn
            .execute(
                "INSERT INTO channel_groups (home_id, id, name) VALUES (?1, 'grp_pair', 'Pair');",
                [HOME_ID],
            )
            .expect("test group inserted");
        for channel_id in ["ch_one", "ch_two"] {
            core.conn
                .execute(
                    "INSERT INTO group_channels (home_id, group_id, channel_id) VALUES (?1, 'grp_pair', ?2);",
                    [HOME_ID, channel_id],
                )
                .expect("group channel inserted");
        }
    }).await.expect("database available");

    let request = IpcRequest {
        v: PROTOCOL_VERSION,
        id: "group_pair".to_owned(),
        op: "group.set".to_owned(),
        home: Some(HOME_ID.to_owned()),
        device: None,
        channel: None,
        group: Some("grp_pair".to_owned()),
        value: Some(true),
        expected_revision: None,
        since_cursor: None,
        instance_id: None,
        payload: None,
    };
    let response = tokio::time::timeout(Duration::from_secs(4), daemon.handle(&request))
        .await
        .expect("both physical-device writes are dispatched concurrently");
    assert_eq!(
        response["data"]["confirmed"].as_array().map(Vec::len),
        Some(2)
    );

    for device_id in ["dev_one", "dev_two"] {
        daemon
            .lan_pool
            .evict(&format!("{HOME_ID}:{device_id}"))
            .await;
    }
    server.abort();
    let _ = server.await;
    drop(daemon);
    let _ = std::fs::remove_dir_all(db_dir);
}

#[tokio::test]
async fn group_batches_multiple_channels_on_one_device_into_one_command() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback listener binds");
    let port = listener.local_addr().expect("listener address").port();
    let command_count = Arc::new(AtomicUsize::new(0));
    let server_count = Arc::clone(&command_count);
    let server = tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        while let Some(command) = read_request_frame(&mut stream).await {
            if command == CommandType::Control.code() {
                server_count.fetch_add(1, Ordering::Relaxed);
            }
            if stream
                .write_all(&eight_channel_status_frame())
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let key = LocalKey::new(String::from_utf8(LOCAL_KEY.to_vec()).expect("valid test key"))
        .expect("test key is accepted");
    let (db_dir, db_path) = temp_db_path();
    let mut daemon = RealDaemon::open_at(&db_path, Arc::new(LoopbackSecretStore { key }))
        .expect("daemon opens with isolated database and secret store");
    daemon.lan_pool = LanPool::with_port(port);
    daemon.with_core(|core| {
        core.conn
            .execute(
                "INSERT INTO devices (home_id, id, vendor_id, name, protocol, host_hint, key_ref)
                 VALUES (?1, 'dev_pair', ?2, 'Pair', '3.3', '127.0.0.1', 'keyring:test');",
                [HOME_ID, DEVICE_ID],
            )
            .expect("test device inserted");
        core.conn
            .execute(
                "INSERT INTO channel_groups (home_id, id, name) VALUES (?1, 'grp_pair', 'Pair');",
                [HOME_ID],
            )
            .expect("test group inserted");
        for dp in 1_i64..=8 {
            let channel_id = format!("ch_pair_{dp}");
            core.conn
                .execute(
                    "INSERT INTO channels (home_id, id, device_id, name, kind, lan_dp, lan_verified)
                     VALUES (?1, ?2, 'dev_pair', ?2, 'switch', ?3, 1);",
                    rusqlite::params![HOME_ID, channel_id, dp],
                )
                .expect("verified test channel inserted");
            core.conn
                .execute(
                    "INSERT INTO group_channels (home_id, group_id, channel_id) VALUES (?1, 'grp_pair', ?2);",
                    [HOME_ID, channel_id.as_str()],
                )
                .expect("group channel inserted");
        }
    }).await.expect("database available");

    let mut request = IpcRequest {
        v: PROTOCOL_VERSION,
        id: "group_same_device".to_owned(),
        op: "group.set".to_owned(),
        home: Some(HOME_ID.to_owned()),
        device: None,
        channel: None,
        group: Some("grp_pair".to_owned()),
        value: Some(true),
        expected_revision: None,
        since_cursor: None,
        instance_id: None,
        payload: None,
    };
    let response = tokio::time::timeout(Duration::from_secs(4), daemon.handle(&request))
        .await
        .expect("one physical-device batch receives a fresh report");
    assert_eq!(
        response["data"]["confirmed"].as_array().map(Vec::len),
        Some(8)
    );
    assert_eq!(command_count.load(Ordering::Relaxed), 1);

    // Exercise the same path as a real IPC handler, including durable request
    // reservation, OS-store adapter call, loopback protocol, and SQLite commit.
    let mut samples = Vec::new();
    for index in 0..100 {
        request.id = format!("bench_group_{index}");
        let start = std::time::Instant::now();
        let response = daemon.handle(&request).await;
        samples.push(start.elapsed());
        assert_eq!(
            response["data"]["confirmed"].as_array().map(Vec::len),
            Some(8),
            "loopback request {index} took {:?}: {response}",
            start.elapsed()
        );
    }
    samples.sort();
    assert_eq!(command_count.load(Ordering::Relaxed), 101);
    println!(
        "8-channel loopback: 100 requests, p50={:?} p95={:?}",
        samples[49], samples[94]
    );

    daemon.lan_pool.evict(&format!("{HOME_ID}:dev_pair")).await;
    server.abort();
    let _ = server.await;
    drop(daemon);
    let _ = std::fs::remove_dir_all(db_dir);
}

fn eight_channel_status_frame() -> Vec<u8> {
    let cipher = TuyaCipher::new(LOCAL_KEY).expect("synthetic device key is valid");
    let encrypted = cipher
        .ecb_encrypt(
            br#"{"dps":{"1":true,"2":true,"3":true,"4":true,"5":true,"6":true,"7":true,"8":true}}"#,
        )
        .expect("eight-channel status payload encrypts");
    let mut body = 0_u32.to_be_bytes().to_vec();
    body.extend_from_slice(&encrypted);
    frame::pack_55aa(
        1,
        CommandType::DpQuery.code(),
        &body,
        frame::Integrity::Crc32,
    )
}
