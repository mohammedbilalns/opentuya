use super::*;
use crate::backend_tests::{
    HOME_ID, LOCAL_KEY, LoopbackSecretStore, read_request_frame, serve_status_device, temp_db_path,
};
use crate::lan::LanPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use tuya_ipc::{AsyncIpcHandler, PROTOCOL_VERSION};
use tuya_storage::LocalKey;

fn announcement(vendor_id: &str) -> DiscoveredUnit {
    DiscoveredUnit {
        vendor_id: vendor_id.to_owned(),
        masked_vendor_id: "test".to_owned(),
        masked_product_id: None,
        addr: "127.0.0.1".to_owned(),
        protocol: "3.3".to_owned(),
    }
}

#[tokio::test]
async fn refresh_operations_reject_an_unknown_explicit_home() {
    let key =
        LocalKey::new(String::from_utf8(LOCAL_KEY.to_vec()).expect("valid key")).expect("accepted");
    let (dir, db_path) = temp_db_path();
    let daemon =
        RealDaemon::open_at(&db_path, Arc::new(LoopbackSecretStore { key })).expect("daemon opens");
    for op in ["status", "device.probe", "discover"] {
        let request = serde_json::from_value(json!({
            "v": PROTOCOL_VERSION,
            "id": op,
            "op": op,
            "home": "h_missing",
            "device": "dev_unknown",
            "payload": { "seconds": 1 },
        }))
        .expect("request decodes");
        let response = daemon.handle(&request).await;
        assert_eq!(response["code"], "forbidden", "{op} response: {response}");
    }
    drop(daemon);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn discovery_authenticates_endpoint_before_committing_within_the_selected_home() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback binds");
    let port = listener
        .local_addr()
        .expect("loopback socket address")
        .port();
    let server = tokio::spawn(serve_status_device(listener));
    let silent = TcpListener::bind(("127.0.0.2", port))
        .await
        .expect("second loopback binds");
    let silent_server = tokio::spawn(async move {
        let (mut stream, _) = silent.accept().await.expect("second endpoint connects");
        read_request_frame(&mut stream)
            .await
            .expect("second endpoint receives a query");
        // Close the socket without returning a device report.
    });
    let key =
        LocalKey::new(String::from_utf8(LOCAL_KEY.to_vec()).expect("valid key")).expect("accepted");
    let (dir, db_path) = temp_db_path();
    let mut daemon =
        RealDaemon::open_at(&db_path, Arc::new(LoopbackSecretStore { key })).expect("daemon opens");
    daemon.lan_pool = LanPool::with_port(port);
    daemon.with_core(|core| {
        core.conn.execute(
            "INSERT INTO homes (id, name, timezone, owner_id) VALUES ('h_other', 'Other', 'UTC', ?1);",
            [&core.owner_id],
        ).expect("insert another home");
        core.conn.execute(
            "INSERT INTO devices (home_id, id, vendor_id, name, key_ref, host_hint)
             VALUES (?1, 'dev_a', 'vendor_aaa', 'Lamp', 'keyring:test', NULL),
                    (?1, 'dev_b', 'vendor_bbb', 'Silent', 'keyring:test', '127.0.0.9'),
                    ('h_other', 'dev_c', 'vendor_aaa', 'Other home', 'keyring:test', NULL);",
            [HOME_ID],
        ).expect("insert devices");
        core.conn.execute(
            "INSERT INTO channels (home_id, id, device_id, name, kind, lan_dp, lan_verified)
             VALUES (?1, 'ch_a', 'dev_a', 'Lamp', 'switch', 1, 1);",
            [HOME_ID],
        ).expect("insert a verified mapping");
        assert!(has_missing_hosts(&core.conn, HOME_ID).expect("query succeeds"));
    }).await.expect("database available");

    let mut silent_announcement = announcement("vendor_bbb");
    silent_announcement.addr = "127.0.0.2".to_owned();
    let units = [
        announcement("vendor_aaa"),
        silent_announcement,
        announcement("vendor_unenrolled"),
    ];
    let matches = daemon
        .reconcile_discovered_devices(HOME_ID, &units, false)
        .await
        .expect("reconcile");
    assert_eq!(matches.len(), 2);
    assert!(
        matches
            .iter()
            .any(|result| result.vendor_id == "vendor_aaa" && result.updated)
    );
    assert!(
        matches
            .iter()
            .any(|result| result.vendor_id == "vendor_bbb" && !result.updated)
    );

    daemon
        .with_core(|core| {
            let (host, protocol, state): (String, String, String) = core
                .conn
                .query_row(
                    "SELECT d.host_hint, d.protocol, o.value_json FROM devices d
             JOIN observations o ON o.home_id = d.home_id AND o.channel_id = 'ch_a'
             WHERE d.home_id = ?1 AND d.id = 'dev_a';",
                    [HOME_ID],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .expect("authenticated endpoint and observation committed together");
            assert_eq!(host, "127.0.0.1");
            assert_eq!(protocol, "3.3");
            assert_eq!(state, r#"{"type":"bool","value":true}"#);
            let untouched: u32 = core
                .conn
                .query_row(
                    "SELECT count(*) FROM devices
                 WHERE (home_id = ?1 AND id = 'dev_b' AND host_hint = '127.0.0.9')
                    OR (home_id = 'h_other' AND id = 'dev_c' AND host_hint IS NULL);",
                    [HOME_ID],
                    |row| row.get(0),
                )
                .expect("query untouched hosts");
            assert_eq!(untouched, 2);
        })
        .await
        .expect("database available");
    server.abort();
    let _ = server.await;
    silent_server
        .await
        .expect("second endpoint did not authenticate");
    drop(daemon);
    let _ = std::fs::remove_dir_all(dir);
}
