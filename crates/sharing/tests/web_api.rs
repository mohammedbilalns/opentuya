use rusqlite::Connection;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tuya_domain::{ChannelId, FakeClock, HomeId, UserId};
use tuya_sharing::{
    BroadcastEvent, ControlOutcome, RateLimiter, WebAppState, WebControlBackend,
    allow_event_delivery, build_web_router, issue_session, revoke_member,
};
use tuya_storage::{MIGRATIONS, apply_migrations, check_sqlite_capabilities, configure_connection};

const CANARY_KEY_REF: &str = "canary_local_key_secret_999";
const CANARY_PROVIDER_TOKEN: &str = "canary_provider_token_888";
const ORIGIN: &str = "https://home.example.invalid";

struct StubControl;

impl WebControlBackend for StubControl {
    fn set_channel_state(
        &self,
        _home_id: &HomeId,
        _actor_id: &UserId,
        _request_id: &str,
        channel_id: &ChannelId,
        _value: bool,
    ) -> ControlOutcome {
        if channel_id.as_str() == "ch_uncertain" {
            return ControlOutcome::Unknown {
                message: "Outcome uncertain; reconcile first.".to_owned(),
            };
        }
        ControlOutcome::Confirmed { revision: 42 }
    }
}

fn spawn_test_server() -> (std::net::SocketAddr, Arc<WebAppState>, String, String) {
    let conn = Connection::open_in_memory().expect("db");
    configure_connection(&conn, false).expect("cfg");
    check_sqlite_capabilities(&conn).expect("caps");
    apply_migrations(&conn, &MIGRATIONS).expect("migrate");
    conn.execute_batch(&format!(
        "INSERT INTO users VALUES ('u_owner','Owner','local://tuyad','owner');
         INSERT INTO users VALUES ('u_guest','Guest','idp','guest');
         INSERT INTO accounts VALUES ('acc1','tuya','in','up_1','{CANARY_PROVIDER_TOKEN}');
         INSERT INTO homes (id,name,timezone,owner_id,account_id,upstream_home_id)
           VALUES ('h1','H1','UTC','u_owner','acc1','uh1');
         INSERT INTO members VALUES ('h1','u_guest','guest',NULL);
         INSERT INTO devices (home_id,id,vendor_id,name,key_ref) VALUES
           ('h1','d_pub','vid_secret_pub','Public Switch','{CANARY_KEY_REF}'),
           ('h1','d_priv','vid_secret_priv','Private Bedroom','{CANARY_KEY_REF}');
         INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified) VALUES
           ('h1','ch_view','d_pub','Porch View','switch',1,1),
           ('h1','ch_ctrl','d_pub','Hall Control','switch',2,1),
           ('h1','ch_hidden','d_priv','Bedroom Hidden','switch',3,1);
         INSERT INTO channel_groups VALUES ('h1','g1','Evening');
         INSERT INTO group_channels VALUES ('h1','g1','ch_view'),('h1','g1','ch_hidden');
         INSERT INTO grants VALUES ('h1','u_guest','ch_view','view');
         INSERT INTO grants VALUES ('h1','u_guest','ch_ctrl','control');
         INSERT INTO audit_events (home_id,actor_id,action,target_id,outcome,created_ms) VALUES
           ('h1','u_owner','channel.set','ch_view','confirmed',1000),
           ('h1','u_owner','channel.set','ch_hidden','confirmed',1001);"
    ))
    .expect("seed");

    let owner_sess =
        issue_session(&conn, &UserId::new("u_owner").expect("u"), 1_000, 3600).expect("s");
    let guest_sess =
        issue_session(&conn, &UserId::new("u_guest").expect("g"), 1_000, 3600).expect("s");
    let mut csrf = HashMap::new();
    csrf.insert(owner_sess.raw_token.clone(), owner_sess.csrf_token.clone());
    csrf.insert(guest_sess.raw_token.clone(), guest_sess.csrf_token.clone());
    let (events, _) = broadcast::channel(16);

    let state = Arc::new(WebAppState {
        public_origin: ORIGIN.to_owned(),
        conn: Mutex::new(conn),
        csrf_tokens: Mutex::new(csrf),
        rate_limiter: Mutex::new(RateLimiter::new(5, 60_000, 32)),
        clock: Arc::new(FakeClock::new(2_000)),
        control: Arc::new(StubControl),
        events,
    });
    let router = build_web_router(Arc::clone(&state));
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    std_listener.set_nonblocking(true).expect("nonblocking");
    let addr = std_listener.local_addr().expect("addr");
    let tokio_listener = tokio::net::TcpListener::from_std(std_listener).expect("tokio listener");
    tokio::spawn(async move {
        let _ = axum::serve(tokio_listener, router).await;
    });
    (addr, state, guest_sess.raw_token, guest_sess.csrf_token)
}

async fn http_req(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> String {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let has_connection = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("connection"));
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n");
    if !has_connection {
        req.push_str("Connection: close\r\n");
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    stream.write_all(req.as_bytes()).await.expect("write");
    let mut resp = Vec::new();
    let mut buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        match tokio::time::timeout_at(deadline, stream.read(&mut buf)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Ok(n)) => {
                resp.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&resp);
                if let Some((head, tail)) = text.split_once("\r\n\r\n") {
                    let cl = head.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())?
                    });
                    if let Some(len) = cl
                        && tail.len() >= len
                    {
                        break;
                    }
                    if head.starts_with("HTTP/1.1 101") {
                        break;
                    }
                }
            }
            Ok(Err(_)) => break,
        }
    }
    String::from_utf8_lossy(&resp).into_owned()
}

#[tokio::test]
async fn filters_guest_views_enforces_no_store_csrf_and_strips_all_secrets() {
    let (addr, state, guest_tok, guest_csrf) = spawn_test_server();
    let cookie = format!("tuyad_session={guest_tok}");

    // Unauthenticated rejected with no-store.
    let unauth = http_req(addr, "GET", "/v1/homes", &[], "").await;
    assert!(unauth.starts_with("HTTP/1.1 401"));
    assert!(
        unauth
            .to_ascii_lowercase()
            .contains("cache-control: no-store, private")
    );

    // Guest summary hides private device name, count, hidden channel, group member, and audit row.
    let summary = http_req(
        addr,
        "GET",
        "/v1/homes/h1/summary",
        &[("Cookie", &cookie)],
        "",
    )
    .await;
    assert!(summary.starts_with("HTTP/1.1 200"));
    assert!(summary.contains("Public Switch"));
    assert!(!summary.contains("Private Bedroom"));
    assert!(!summary.contains("ch_hidden"));
    assert!(summary.contains("\"device_count\":1"));
    for secret in [
        CANARY_KEY_REF,
        CANARY_PROVIDER_TOKEN,
        "vid_secret_pub",
        "vid_secret_priv",
    ] {
        assert!(!summary.contains(secret));
    }

    // Mobile panel uses no-store, strips invite fragment, and never queues offline writes.
    let html = http_req(addr, "GET", "/", &[], "").await;
    assert!(
        html.to_ascii_lowercase()
            .contains("cache-control: no-store, private")
    );
    assert!(html.contains("replaceState"));
    assert!(html.contains("never queued"));

    // Guest cannot control view-only channel; can control granted channel with CSRF + Origin.
    let denied = http_req(
        addr,
        "PUT",
        "/v1/homes/h1/channels/ch_view/state",
        &[
            ("Cookie", &cookie),
            ("Origin", ORIGIN),
            ("X-CSRF-Token", &guest_csrf),
            ("Content-Type", "application/json"),
        ],
        r#"{"request_id":"req_g1","value":true}"#,
    )
    .await;
    assert!(denied.starts_with("HTTP/1.1 403"));

    let allowed = http_req(
        addr,
        "PUT",
        "/v1/homes/h1/channels/ch_ctrl/state",
        &[
            ("Cookie", &cookie),
            ("Origin", ORIGIN),
            ("X-CSRF-Token", &guest_csrf),
            ("Content-Type", "application/json"),
        ],
        r#"{"request_id":"req_g2","value":true}"#,
    )
    .await;
    assert!(allowed.starts_with("HTTP/1.1 200"));
    assert!(allowed.contains("\"status\":\"confirmed\""));

    // WebSocket upgrade rejects mismatched Origin.
    let bad_ws = http_req(
        addr,
        "GET",
        "/v1/events?home=h1",
        &[
            ("Cookie", &cookie),
            ("Origin", "https://evil.example.invalid"),
            ("Upgrade", "websocket"),
            ("Connection", "Upgrade"),
            ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="),
            ("Sec-WebSocket-Version", "13"),
        ],
        "",
    )
    .await;
    assert!(
        bad_ws.starts_with("HTTP/1.1 403"),
        "expected 403 for bad WS origin, got: {}",
        bad_ws.lines().next().unwrap_or("")
    );

    // Per-event grant recheck hides private channel and stops delivery after revocation.
    let h1 = HomeId::new("h1").expect("h1");
    let guest = UserId::new("u_guest").expect("g");
    let owner = UserId::new("u_owner").expect("o");
    let hidden_ev = BroadcastEvent {
        home_id: h1.clone(),
        channel_id: Some(ChannelId::new("ch_hidden").expect("ch")),
        revoked_user_id: None,
        payload: serde_json::json!({ "event": "observation" }),
    };
    let pub_ev = BroadcastEvent {
        home_id: h1.clone(),
        channel_id: Some(ChannelId::new("ch_view").expect("ch")),
        revoked_user_id: None,
        payload: serde_json::json!({ "event": "observation" }),
    };
    {
        let mut conn = state.conn.lock().expect("conn");
        assert!(!allow_event_delivery(&conn, &h1, &guest, &hidden_ev, 2_000).expect("check"));
        assert!(allow_event_delivery(&conn, &h1, &guest, &pub_ev, 2_000).expect("check"));
        revoke_member(&mut conn, &h1, &owner, &guest, 2_500).expect("revoke");
        assert!(!allow_event_delivery(&conn, &h1, &guest, &pub_ev, 2_600).expect("after revoke"));
    }
}
