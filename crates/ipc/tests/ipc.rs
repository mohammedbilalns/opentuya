use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tuya_domain::{DisplayName, HomeId, UserId};
use tuya_ipc::{
    IpcRequest, IpcState, MAX_FRAME_BYTES, PROTOCOL_VERSION, bind_private_socket, current_uid,
    open_subscription_stream, read_value, send_request, serve_listener, validate_peer_uid,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "opentuya_ipc_test_{label}_{}_{nanos}_{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("mkdir");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod");
        Self(path)
    }

    fn sock(&self) -> PathBuf {
        self.0.join("tuyad/control.sock")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn send_raw_line(sock: &std::path::Path, raw: &[u8]) -> Value {
    let stream = UnixStream::connect(sock).await.expect("connect");
    let (r, mut w) = stream.into_split();
    w.write_all(raw).await.expect("write");
    w.flush().await.expect("flush");
    let mut reader = BufReader::new(r);
    tokio::time::timeout(Duration::from_secs(5), read_value(&mut reader))
        .await
        .expect("timed out waiting for response")
        .expect("read response")
}

#[tokio::test]
async fn creates_private_socket_and_rejects_other_linux_uid() {
    let tmp = TempDir::new("uid");
    let sock = tmp.sock();
    let listener = bind_private_socket(&sock).expect("bind");
    let parent_mode = fs::symlink_metadata(sock.parent().expect("parent"))
        .expect("parent meta")
        .permissions()
        .mode()
        & 0o777;
    let sock_mode = fs::symlink_metadata(&sock)
        .expect("sock meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(parent_mode, 0o700);
    assert_eq!(sock_mode, 0o600);

    let uid = current_uid().expect("uid");
    assert!(validate_peer_uid(uid, uid).is_ok());
    assert!(validate_peer_uid(uid.saturating_add(1), uid).is_err());

    // Spawn server expecting a different UID and confirm our real connection is dropped.
    let state = Arc::new(Mutex::new(
        IpcState::with_synthetic_fixtures("inst_1").expect("state"),
    ));
    let (tx, rx) = watch::channel(false);
    let task = tokio::spawn(serve_listener(listener, state, uid.saturating_add(1), rx));

    let req = IpcRequest {
        v: PROTOCOL_VERSION,
        id: "req_uid".to_owned(),
        op: "discover".to_owned(),
        home: None,
        device: None,
        channel: None,
        group: None,
        value: None,
        expected_revision: None,
        since_cursor: None,
        instance_id: None,
        payload: None,
    };
    assert!(send_request(&sock, &req).await.is_err());
    let _ = tx.send(true);
    let _ = task.await;
}

#[tokio::test]
async fn validates_version_malformed_json_frame_bounds_and_ambiguous_names() {
    let tmp = TempDir::new("proto");
    let sock = tmp.sock();
    let listener = bind_private_socket(&sock).expect("bind");
    let mut state = IpcState::with_synthetic_fixtures("inst_proto").expect("state");
    state.add_home(
        HomeId::new("h2").expect("h2"),
        DisplayName::new("Example Home").expect("dup name"),
        UserId::new("usr_syn_owner").expect("owner"),
    );
    let state = Arc::new(Mutex::new(state));
    let (tx, rx) = watch::channel(false);
    let task = tokio::spawn(serve_listener(
        listener,
        state,
        current_uid().expect("uid"),
        rx,
    ));

    let bad_json = send_raw_line(&sock, b"{broken\n").await;
    assert_eq!(bad_json["code"], "malformed_json");

    let bad_ver = send_raw_line(&sock, b"{\"v\":99,\"id\":\"req_v\",\"op\":\"discover\"}\n").await;
    assert_eq!(bad_ver["code"], "unsupported_version");

    let mut oversized = vec![b'a'; MAX_FRAME_BYTES + 10];
    oversized.push(b'\n');
    let too_big = send_raw_line(&sock, &oversized).await;
    assert_eq!(too_big["code"], "frame_too_large");

    let ambiguous = send_request(
        &sock,
        &IpcRequest {
            v: PROTOCOL_VERSION,
            id: "req_amb".to_owned(),
            op: "status".to_owned(),
            home: Some("Example Home".to_owned()),
            device: None,
            channel: None,
            group: None,
            value: None,
            expected_revision: None,
            since_cursor: None,
            instance_id: None,
            payload: None,
        },
    )
    .await
    .expect("ambiguous response");
    assert_eq!(ambiguous["code"], "ambiguous_name");

    let _ = tx.send(true);
    let _ = task.await;
}

#[tokio::test]
async fn forces_resync_on_event_loss_or_restart_and_slow_client_never_blocks() {
    let tmp = TempDir::new("sub");
    let sock = tmp.sock();
    let listener = bind_private_socket(&sock).expect("bind");
    let state = Arc::new(Mutex::new(
        IpcState::with_synthetic_fixtures("inst_a")
            .expect("state")
            .with_ring_capacity(2)
            .with_subscriber_queue(1),
    ));
    let (tx, rx) = watch::channel(false);
    let task = tokio::spawn(serve_listener(
        listener,
        state,
        current_uid().expect("uid"),
        rx,
    ));

    // Open a slow subscriber that never drains incoming events.
    let sub_req = IpcRequest {
        v: PROTOCOL_VERSION,
        id: "req_sub_slow".to_owned(),
        op: "subscribe".to_owned(),
        home: Some("h1".to_owned()),
        device: None,
        channel: None,
        group: None,
        value: None,
        expected_revision: None,
        since_cursor: None,
        instance_id: None,
        payload: None,
    };
    let (initial, _slow_reader) = open_subscription_stream(&sock, &sub_req)
        .await
        .expect("slow subscribe");
    assert_eq!(initial["event"], "snapshot");

    // Issue 6 writes; slow client must never stall device command processing.
    for i in 0..6 {
        let cmd = IpcRequest {
            v: PROTOCOL_VERSION,
            id: format!("req_fast_{i}"),
            op: "channel.set".to_owned(),
            home: Some("h1".to_owned()),
            device: None,
            channel: Some("ch_porch".to_owned()),
            group: None,
            value: Some(i % 2 == 0),
            expected_revision: None,
            since_cursor: None,
            instance_id: None,
            payload: None,
        };
        let resp = tokio::time::timeout(Duration::from_secs(2), send_request(&sock, &cmd))
            .await
            .expect("command must not block")
            .expect("send ok");
        assert_eq!(resp["status"], "confirmed");
    }

    // Old cursor forces resync because ring capacity was 2.
    let lagged = IpcRequest {
        v: PROTOCOL_VERSION,
        id: "req_sub_lag".to_owned(),
        op: "subscribe".to_owned(),
        home: Some("h1".to_owned()),
        device: None,
        channel: None,
        group: None,
        value: None,
        expected_revision: None,
        since_cursor: Some(0),
        instance_id: Some("inst_a".to_owned()),
        payload: None,
    };
    let (lag_resp, _) = open_subscription_stream(&sock, &lagged)
        .await
        .expect("lag sub");
    assert_eq!(lag_resp["event"], "resync");
    assert_eq!(lag_resp["reason"], "cursor_expired");

    // Different instance_id simulates a daemon restart and forces resync.
    let restarted = IpcRequest {
        v: PROTOCOL_VERSION,
        id: "req_sub_restart".to_owned(),
        op: "subscribe".to_owned(),
        home: Some("h1".to_owned()),
        device: None,
        channel: None,
        group: None,
        value: None,
        expected_revision: None,
        since_cursor: Some(6),
        instance_id: Some("inst_old".to_owned()),
        payload: None,
    };
    let (restart_resp, _) = open_subscription_stream(&sock, &restarted)
        .await
        .expect("restart sub");
    assert_eq!(restart_resp["event"], "resync");
    assert_eq!(restart_resp["reason"], "daemon_restarted");

    let _ = tx.send(true);
    let _ = task.await;
}
