use crate::backend::RealDaemon;
use crate::backend_tests::{HOME_ID, LOCAL_KEY, LoopbackSecretStore, temp_db_path};
use std::sync::Arc;
use tokio::sync::watch;
use tokio::time::{Duration, timeout};
use tuya_ipc::{
    IpcRequest, bind_private_socket, current_uid, open_subscription_stream, parse_request_line,
    read_value, serve_handler_listener,
};
use tuya_storage::LocalKey;

fn subscribe() -> IpcRequest {
    parse_request_line(r#"{"v":1,"id":"watch","op":"subscribe","home":"h_local_default"}"#)
        .expect("subscription")
}

#[tokio::test]
async fn real_socket_stream_tracks_commits_and_resyncs_only_for_the_owned_home() {
    let (dir, db) = temp_db_path();
    let socket = dir.join("test.sock");
    let key = LocalKey::new(String::from_utf8_lossy(LOCAL_KEY).into_owned()).expect("test key");
    let daemon =
        Arc::new(RealDaemon::open_at(&db, Arc::new(LoopbackSecretStore { key })).expect("daemon"));
    let (stop, shutdown) = watch::channel(false);
    let server = tokio::spawn(serve_handler_listener(
        bind_private_socket(&socket).expect("bind"),
        daemon.clone(),
        current_uid().expect("uid"),
        shutdown,
    ));
    let mut req = subscribe();
    let (initial, mut reader) = open_subscription_stream(&socket, &req)
        .await
        .expect("watch");
    assert_eq!(initial["event"], "snapshot");
    assert_eq!(initial["data"]["selected_home_id"], HOME_ID);
    daemon.with_core(|core| {
        core.conn.execute_batch(
            "INSERT INTO users VALUES ('other','Other','test','other');
             INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h_other','Other','UTC','other');
             INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h_local_default','d','v','Dev');
             INSERT INTO channels (home_id,id,device_id,name,kind) VALUES ('h_local_default','c','d','Relay','switch');
             INSERT INTO observations VALUES ('h_local_default','c','{\"type\":\"bool\",\"value\":true}','lan',1,5);"
        ).expect("seed state");
        core.publish_home("h_other");
        core.publish_home(HOME_ID);
    }).await.expect("worker");
    let update = timeout(Duration::from_secs(2), read_value(&mut reader))
        .await
        .expect("event deadline")
        .expect("event");
    assert_eq!(update["home"], HOME_ID);
    assert_eq!(update["cursor"], 1);
    assert_eq!(update["channels"][0]["observed"]["value"]["value"], true);
    assert_eq!(update["data"]["homes"].as_array().map(Vec::len), Some(1));
    req.since_cursor = Some(0);
    req.instance_id = initial["instance_id"].as_str().map(str::to_owned);
    let (rejoined, _) = open_subscription_stream(&socket, &req)
        .await
        .expect("reconnect");
    assert_eq!(rejoined["reason"], "cursor_expired");
    req.instance_id = Some("old".to_owned());
    let (restarted, _) = open_subscription_stream(&socket, &req)
        .await
        .expect("new instance");
    assert_eq!(restarted["reason"], "daemon_restarted");
    req.home = Some("h_other".to_owned());
    let (denied, _) = open_subscription_stream(&socket, &req)
        .await
        .expect("access result");
    assert_eq!(denied["code"], "forbidden");
    daemon
        .with_core(|core| {
            core.conn
                .execute("UPDATE homes SET owner_id='other' WHERE id=?1", [HOME_ID])
                .expect("transfer");
            core.publish_home(HOME_ID);
        })
        .await
        .expect("worker");
    assert!(
        timeout(Duration::from_secs(2), read_value(&mut reader))
            .await
            .expect("stream closes")
            .is_err()
    );
    stop.send(true).expect("stop");
    server.await.expect("server task").expect("clean stop");
    drop(daemon);
    std::fs::remove_dir_all(dir).expect("remove test database");
}

#[tokio::test]
async fn scheduler_bounds_waiters_and_cancellation_releases_queue_capacity() {
    use tuya_device_manager::DeviceScheduler;
    use tuya_domain::{DeviceId, HomeId};
    let scheduler = DeviceScheduler::new(1);
    let home = HomeId::new("home").expect("home");
    let device = DeviceId::new("device").expect("device");
    let active = scheduler
        .try_idle(home.clone(), device.clone())
        .expect("first operation");
    let mut queued = Box::pin(scheduler.acquire(home.clone(), device.clone()));
    tokio::select! {
        biased;
        _ = &mut queued => panic!("active device accepted a second operation"),
        _ = std::future::ready(()) => {}
    }
    assert!(
        scheduler
            .acquire(home.clone(), device.clone())
            .await
            .is_none()
    );
    assert!(
        scheduler
            .try_idle(HomeId::new("other").expect("home"), device.clone())
            .is_some()
    );
    drop(queued);
    drop(active);
    assert!(scheduler.try_idle(home, device).is_some());
}

#[tokio::test]
async fn warm_snapshot_bypasses_a_blocked_worker_and_expires_on_commit() {
    use tuya_ipc::AsyncIpcHandler;

    let (dir, db) = temp_db_path();
    let key = LocalKey::new(String::from_utf8_lossy(LOCAL_KEY).into_owned()).expect("test key");
    let daemon = RealDaemon::open_at(&db, Arc::new(LoopbackSecretStore { key })).expect("daemon");
    let mut req = subscribe();
    req.op = "ui.snapshot".to_owned();
    let initial = daemon.handle(&req).await;
    let (start, ready) = tokio::sync::oneshot::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let writer = daemon.clone();
    let write = tokio::spawn(async move {
        writer
            .with_core(move |core| {
                start.send(()).expect("signal writer started");
                gate.recv_timeout(Duration::from_secs(2))
                    .expect("release writer");
                core.conn
                    .execute("UPDATE homes SET name='Changed' WHERE id=?1", [HOME_ID])
                    .expect("rename");
            })
            .await
            .expect("worker");
    });
    ready.await.expect("worker running");
    req.id = "second".to_owned();
    let cached = timeout(Duration::from_millis(200), daemon.handle(&req))
        .await
        .expect("cache hit");
    assert_eq!(cached["id"], "second");
    assert_eq!(cached["data"], initial["data"]);
    release.send(()).expect("release");
    write.await.expect("committed");
    assert_eq!(
        daemon.handle(&req).await["data"]["homes"][0]["name"],
        "Changed"
    );
    let mut diagnostics = req.clone();
    diagnostics.op = "diagnostics.export".to_owned();
    let report = daemon.handle(&diagnostics).await;
    assert!(
        report["data"]["performance"]["db_round_trip"]["count"]
            .as_u64()
            .is_some_and(|count| count >= 3)
    );
    req.home = Some("h_missing".to_owned());
    assert_eq!(daemon.handle(&req).await["code"], "forbidden");
    drop(daemon);
    std::fs::remove_dir_all(dir).expect("cleanup");
}
