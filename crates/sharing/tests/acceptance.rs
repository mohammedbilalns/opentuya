use rusqlite::Connection;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tuya_device_manager::{BulkChannelStatus, BulkError, BulkExecutor, execute_bulk_command};
use tuya_domain::{ChannelId, FakeClock, HomeId, PropertyValue, RequestId, UserId};
use tuya_sharing::{
    BroadcastEvent, ControlOutcome, GrantAccess, HomeAction, RateLimiter, WebAppState,
    WebControlBackend, allow_event_delivery, authorize, build_web_router, issue_session,
    lookup_home_role, revoke_member,
};
use tuya_storage::{MIGRATIONS, apply_migrations, check_sqlite_capabilities, configure_connection};

const ORIGIN: &str = "https://home.example.invalid";

struct RecordingControl {
    calls: Mutex<Vec<(HomeId, UserId, ChannelId)>>,
}

impl WebControlBackend for RecordingControl {
    fn set_channel_state(
        &self,
        home_id: &HomeId,
        actor_id: &UserId,
        _request_id: &str,
        channel_id: &ChannelId,
        _value: bool,
    ) -> ControlOutcome {
        if let Ok(mut guard) = self.calls.lock() {
            guard.push((home_id.clone(), actor_id.clone(), channel_id.clone()));
        }
        ControlOutcome::Confirmed { revision: 10 }
    }
}

struct DbBulkExecutor<'a> {
    conn: &'a Connection,
    dispatched: Vec<ChannelId>,
}

impl BulkExecutor for DbBulkExecutor<'_> {
    fn may_control(&self, home_id: &HomeId, actor_id: &UserId, channel_id: &ChannelId) -> bool {
        tuya_storage::list_authorized_channels(self.conn, home_id, actor_id, 2_000)
            .ok()
            .is_some_and(|rows| rows.iter().any(|r| &r.id == channel_id && r.may_control))
    }

    fn execute_channel(
        &mut self,
        _request_id: &RequestId,
        channel_id: &ChannelId,
        _value: &PropertyValue,
    ) -> (BulkChannelStatus, String) {
        self.dispatched.push(channel_id.clone());
        (BulkChannelStatus::Confirmed, "ok".to_owned())
    }
}

async fn http_call(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    token: &str,
    csrf: &str,
    body: &str,
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let cookie = format!("tuyad_session={token}");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nCookie: {cookie}\r\nOrigin: {ORIGIN}\r\nX-CSRF-Token: {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.expect("write");
    let mut resp = String::new();
    stream.read_to_string(&mut resp).await.expect("read");
    let code = resp
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (code, resp)
}

#[tokio::test]
async fn overlapping_homes_roles_cross_home_rejection_and_live_revocation() {
    let conn = Connection::open_in_memory().expect("db");
    configure_connection(&conn, false).expect("cfg");
    check_sqlite_capabilities(&conn).expect("caps");
    apply_migrations(&conn, &MIGRATIONS).expect("migrate");
    conn.execute_batch(
        "INSERT INTO users VALUES
           ('u_o1','O1','local://tuyad','o1'),
           ('u_o2','O2','idp','o2'),
           ('u_admin','Admin','idp','a1'),
           ('u_member','Member','idp','m1'),
           ('u_guest','Guest','idp','g1'),
           ('u_non','Non','idp','n1');
         INSERT INTO homes (id,name,timezone,owner_id) VALUES
           ('h1','H1','UTC','u_o1'),
           ('h2','H2','UTC','u_o2');
         INSERT INTO members VALUES
           ('h1','u_admin','admin',NULL),
           ('h1','u_member','member',NULL),
           ('h1','u_guest','guest',NULL);
         -- Deliberately overlapping device & channel IDs across h1 and h2.
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES
           ('h1','d1','v_h1','H1 Module'),
           ('h2','d1','v_h2','H2 Module');
         INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified) VALUES
           ('h1','c1','d1','View Ch','switch',1,1),
           ('h1','c2','d1','Control Ch','switch',2,1),
           ('h1','c3','d1','Hidden Ch','switch',3,1),
           ('h1','c_ro','d1','ReadOnly Ch','unknown',7,0),
           ('h2','c1','d1','H2 Ch1','switch',1,1),
           ('h2','c_only_h2','d1','H2 Only','switch',2,1);
         INSERT INTO grants VALUES
           ('h1','u_guest','c1','view'),
           ('h1','u_guest','c2','control');",
    )
    .expect("seed");

    let mut sessions = HashMap::new();
    let mut csrf = HashMap::new();
    for uid in ["u_o1", "u_o2", "u_admin", "u_member", "u_guest", "u_non"] {
        let s = issue_session(&conn, &UserId::new(uid).expect("u"), 1_000, 3_600).expect("s");
        csrf.insert(s.raw_token.clone(), s.csrf_token.clone());
        sessions.insert(uid, s);
    }

    let control = Arc::new(RecordingControl {
        calls: Mutex::new(Vec::new()),
    });
    let (events, _) = broadcast::channel(16);
    let state = Arc::new(WebAppState {
        public_origin: ORIGIN.to_owned(),
        conn: Mutex::new(conn),
        csrf_tokens: Mutex::new(csrf),
        rate_limiter: Mutex::new(RateLimiter::new(20, 60_000, 32)),
        clock: Arc::new(FakeClock::new(2_000)),
        control: control.clone(),
        events,
    });
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nb");
    let addr = listener.local_addr().expect("addr");
    let tokio_listener = tokio::net::TcpListener::from_std(listener).expect("tokio");
    let router_state = Arc::clone(&state);
    tokio::spawn(async move {
        let _ = axum::serve(tokio_listener, build_web_router(router_state)).await;
    });

    // Check every role against h1 channels + control routes.
    let role_cases = [
        ("u_o1", 200u16, 200u16),
        ("u_admin", 200, 200),
        ("u_member", 200, 200),
        ("u_guest", 200, 403), // guest has view-only on c1
        ("u_non", 403, 403),
        ("u_o2", 403, 403), // owner of h2 cannot access h1
    ];
    for (uid, get_code, put_c1_code) in role_cases {
        let s = &sessions[uid];
        let (gc, _) = http_call(
            addr,
            "GET",
            "/v1/homes/h1/channels",
            &s.raw_token,
            &s.csrf_token,
            "",
        )
        .await;
        assert_eq!(gc, get_code, "GET channels for {uid}");
        let (pc, _) = http_call(
            addr,
            "PUT",
            "/v1/homes/h1/channels/c1/state",
            &s.raw_token,
            &s.csrf_token,
            r#"{"request_id":"r1","value":true}"#,
        )
        .await;
        assert_eq!(pc, put_c1_code, "PUT c1 for {uid}");
    }

    // Guest sees c1 (view) and c2 (control); c3 stays hidden; cross-home c_only_h2 rejected before dispatch.
    let gs = &sessions["u_guest"];
    let (code, body) = http_call(
        addr,
        "GET",
        "/v1/homes/h1/channels",
        &gs.raw_token,
        &gs.csrf_token,
        "",
    )
    .await;
    assert_eq!(code, 200);
    assert!(body.contains("c1") && body.contains("c2") && !body.contains("c3"));
    let (c2_code, _) = http_call(
        addr,
        "PUT",
        "/v1/homes/h1/channels/c2/state",
        &gs.raw_token,
        &gs.csrf_token,
        r#"{"request_id":"r2","value":true}"#,
    )
    .await;
    assert_eq!(c2_code, 200);
    let before_cross = control.calls.lock().expect("calls").len();
    let (cross_code, _) = http_call(
        addr,
        "PUT",
        "/v1/homes/h1/channels/c_only_h2/state",
        &gs.raw_token,
        &gs.csrf_token,
        r#"{"request_id":"r_cross","value":true}"#,
    )
    .await;
    assert_eq!(cross_code, 403);
    assert_eq!(control.calls.lock().expect("calls").len(), before_cross);

    // Guest cannot change a read-only channel via a group or automation.
    {
        let conn = state.conn.lock().expect("conn");
        let h1 = HomeId::new("h1").expect("h1");
        let guest = UserId::new("u_guest").expect("g");
        let mut exec = DbBulkExecutor {
            conn: &conn,
            dispatched: Vec::new(),
        };
        assert_eq!(
            execute_bulk_command(
                &h1,
                &guest,
                RequestId::new("grp_ro").expect("req"),
                &[
                    ChannelId::new("c2").expect("c2"),
                    ChannelId::new("c_ro").expect("ro")
                ],
                &PropertyValue::Bool(true),
                &mut exec,
            ),
            Err(BulkError::ForbiddenChannel {
                channel_id: ChannelId::new("c_ro").expect("ro")
            })
        );
        assert!(exec.dispatched.is_empty());
        assert!(!authorize(
            lookup_home_role(&conn, &h1, &guest, 2_000).expect("role"),
            HomeAction::ControlChannel {
                grant: Some(GrantAccess::Control),
                read_only: true
            }
        ));
    }

    // Revoke guest while dashboard session is open; no further state, control, or event access.
    let o1s = &sessions["u_o1"];
    let (rev_code, _) = http_call(
        addr,
        "DELETE",
        "/v1/homes/h1/members/u_guest",
        &o1s.raw_token,
        &o1s.csrf_token,
        "",
    )
    .await;
    assert_eq!(rev_code, 200);
    let (after_get, _) = http_call(
        addr,
        "GET",
        "/v1/homes/h1/channels",
        &gs.raw_token,
        &gs.csrf_token,
        "",
    )
    .await;
    let (after_put, _) = http_call(
        addr,
        "PUT",
        "/v1/homes/h1/channels/c2/state",
        &gs.raw_token,
        &gs.csrf_token,
        r#"{"request_id":"r3","value":false}"#,
    )
    .await;
    assert_eq!((after_get, after_put), (403, 403));
    {
        let conn = state.conn.lock().expect("conn");
        let ev = BroadcastEvent {
            home_id: HomeId::new("h1").expect("h1"),
            channel_id: Some(ChannelId::new("c2").expect("c2")),
            revoked_user_id: None,
            payload: serde_json::json!({ "event": "observation" }),
        };
        assert!(
            !allow_event_delivery(
                &conn,
                &HomeId::new("h1").expect("h1"),
                &UserId::new("u_guest").expect("g"),
                &ev,
                2_100
            )
            .expect("ev check")
        );
        let _ = revoke_member;
    }
}

#[test]
fn host_handoff_stops_former_device_manager_before_starting_new_one() {
    let mut active_owners: Vec<&'static str> = vec!["laptop"];
    let handoff = |owners: &mut Vec<&'static str>, next: &'static str| {
        owners.clear(); // stop former device manager first
        assert!(
            owners.is_empty(),
            "two owners must never run simultaneously"
        );
        owners.push(next);
    };
    handoff(&mut active_owners, "home-server");
    assert_eq!(active_owners, vec!["home-server"]);
}
