use crate::backend::RealDaemon;
use crate::backend_tests::{
    DEVICE_ID, HOME_ID, LOCAL_KEY, LoopbackSecretStore, serve_status_device, temp_db_path,
};
use crate::lan::LanPool;
use serde_json::json;
use std::sync::Arc;
use tokio::net::TcpListener;
use tuya_ipc::{AsyncIpcHandler, IpcRequest, PROTOCOL_VERSION};
use tuya_storage::LocalKey;

fn req(
    id: &str,
    op: &str,
    home: Option<&str>,
    device: Option<&str>,
    payload: Option<serde_json::Value>,
) -> IpcRequest {
    IpcRequest {
        v: PROTOCOL_VERSION,
        id: id.to_owned(),
        op: op.to_owned(),
        home: home.map(str::to_owned),
        device: device.map(str::to_owned),
        channel: None,
        group: None,
        value: None,
        expected_revision: None,
        since_cursor: None,
        instance_id: None,
        payload,
    }
}

#[tokio::test]
async fn device_inspect_and_live_automation_run_work_against_real_daemon() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback listener binds");
    let port = listener.local_addr().expect("listener address").port();
    let server = tokio::spawn(serve_status_device(listener));
    let key = LocalKey::new(String::from_utf8(LOCAL_KEY.to_vec()).expect("valid test key"))
        .expect("test key is accepted");
    let (db_dir, db_path) = temp_db_path();
    let mut daemon =
        RealDaemon::open_at(&db_path, Arc::new(LoopbackSecretStore { key })).expect("daemon opens");
    daemon.lan_pool = LanPool::with_port(port);

    daemon
        .with_core(|core| {
            core.conn
                .execute(
                    "INSERT INTO devices (home_id, id, vendor_id, name, protocol, host_hint, key_ref)
                     VALUES (?1, 'dev_auto', ?2, 'Living Module', '3.3', '127.0.0.1', 'keyring:test');",
                    [HOME_ID, DEVICE_ID],
                )
                .expect("device inserted");
            core.conn
                .execute(
                    "INSERT INTO channels (home_id, id, device_id, name, kind, lan_dp, lan_verified)
                     VALUES (?1, 'ch_auto_1', 'dev_auto', 'Living Lamp', 'switch', 1, 1);",
                    [HOME_ID],
                )
                .expect("channel inserted");
            core.conn
                .execute(
                    "INSERT INTO observations (home_id, channel_id, value_json, source, revision, observed_ms)
                     VALUES (?1, 'ch_auto_1', '{\"type\":\"bool\",\"value\":false}', 'lan', 1, 1);",
                    [HOME_ID],
                )
                .expect("observation inserted");
        })
        .await
        .expect("db ok");

    // Inspect by display name (case-insensitive) and verify masked vendor ID + channels.
    let inspected = daemon
        .handle(&req(
            "insp_1",
            "device.inspect",
            Some(HOME_ID),
            Some("living module"),
            None,
        ))
        .await;
    assert_eq!(inspected["event"], "device.inspect");
    assert_eq!(inspected["device"]["id"], "dev_auto");
    assert_eq!(inspected["device"]["channels"][0]["id"], "ch_auto_1");
    assert!(
        !inspected["device"]["masked_vendor_id"]
            .as_str()
            .unwrap_or("")
            .contains(DEVICE_ID)
    );

    // Save a manual scene and run it live (dry_run: false).
    let saved = daemon
        .handle(&req(
            "save_1",
            "automation.save",
            Some(HOME_ID),
            None,
            Some(json!({
                "name": "Lamp On",
                "kind": "scene",
                "trigger_kind": "manual",
                "channel_ids": ["ch_auto_1"],
                "value": true,
            })),
        ))
        .await;
    let auto_id = saved["data"]["id"]
        .as_str()
        .expect("automation id")
        .to_owned();

    let dry = daemon
        .handle(&req(
            "run_dry_1",
            "automation.run",
            Some(HOME_ID),
            None,
            Some(json!({ "automation_id": auto_id, "dry_run": true })),
        ))
        .await;
    assert_eq!(dry["data"]["status"], "Succeeded");
    assert_eq!(dry["data"]["dry_run"], true);
    assert_eq!(dry["data"]["results"][0]["outcome"], "planned");

    let live = daemon
        .handle(&req(
            "run_live_1",
            "automation.run",
            Some(HOME_ID),
            None,
            Some(json!({ "automation_id": auto_id, "dry_run": false })),
        ))
        .await;
    assert_eq!(live["data"]["status"], "Succeeded");
    assert_eq!(live["data"]["dry_run"], false);
    assert_eq!(live["data"]["results"][0]["outcome"], "confirmed");

    // Verify observation was updated by the real command service.
    let obs: String = daemon
        .with_core(|core| {
            core.conn
                .query_row(
                    "SELECT value_json FROM observations WHERE home_id = ?1 AND channel_id = 'ch_auto_1';",
                    [HOME_ID],
                    |row| row.get(0),
                )
                .expect("observation exists")
        })
        .await
        .expect("db ok");
    assert_eq!(obs, "{\"type\":\"bool\",\"value\":true}");

    daemon.lan_pool.evict(&format!("{HOME_ID}:dev_auto")).await;
    server.abort();
    let _ = server.await;
    drop(daemon);
    let _ = std::fs::remove_dir_all(db_dir);
}
