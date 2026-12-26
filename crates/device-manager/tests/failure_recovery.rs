use rusqlite::Connection;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tuya_cloud::{FallbackDecision, decide_cloud_fallback};
use tuya_device_manager::{
    AddressUpdateOutcome, AuthError, ChannelState, CommandEngine, CommandError, CommandRecord,
    CommandStatus, CommandStore, CommandTransport, DeviceAuthenticator, DeviceManager,
    DiscoveryHint, EngineConfig, ObservationReport, PollEvents, ReconnectPolicy, SubmitOutcome,
    WriteCommand,
};
use tuya_domain::trace::{format_command_trace, format_device_trace};
use tuya_domain::{
    Channel, ChannelId, ChannelKind, ConnectionState, Device, DeviceId, DisplayName, FakeClock,
    HomeId, ObservationSource, PropertyValue, RequestId, UserId,
};
use tuya_storage::{
    MIGRATIONS, apply_migrations, backup_database, check_sqlite_capabilities, configure_connection,
    ensure_private_dir, restore_database,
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
            "opentuya_recovery_{label}_{}_{nanos}_{seq}",
            std::process::id()
        ));
        ensure_private_dir(&path).expect("mkdir");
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

struct StubAuth {
    result: Result<(), AuthError>,
}

impl DeviceAuthenticator for StubAuth {
    fn authenticate(
        &mut self,
        _device_id: &DeviceId,
        _vendor_id: &str,
        _candidate_addr: &str,
    ) -> Result<(), AuthError> {
        self.result.clone()
    }
}

#[derive(Default)]
struct FakeStore {
    commands: HashMap<(String, String, String), CommandRecord>,
    read_only: bool,
    fail_next_insert: bool,
}

impl CommandStore for FakeStore {
    fn may_control(
        &self,
        _home_id: &HomeId,
        _actor_id: &UserId,
        _channel_id: &ChannelId,
        _now_ms: u64,
    ) -> Result<bool, CommandError> {
        Ok(true)
    }

    fn get_command(
        &self,
        home_id: &HomeId,
        actor_id: &UserId,
        request_id: &RequestId,
    ) -> Result<Option<CommandRecord>, CommandError> {
        Ok(self
            .commands
            .get(&(
                home_id.as_str().to_owned(),
                actor_id.as_str().to_owned(),
                request_id.as_str().to_owned(),
            ))
            .cloned())
    }

    fn insert_pending(&mut self, record: &CommandRecord) -> Result<(), CommandError> {
        if self.read_only || self.fail_next_insert {
            self.fail_next_insert = false;
            return Err(CommandError::Persistence(
                "storage is read-only or transaction failed".to_owned(),
            ));
        }
        self.commands.insert(
            (
                record.home_id.as_str().to_owned(),
                record.actor_id.as_str().to_owned(),
                record.request_id.as_str().to_owned(),
            ),
            record.clone(),
        );
        Ok(())
    }

    fn finish_command(
        &mut self,
        home_id: &HomeId,
        actor_id: &UserId,
        request_id: &RequestId,
        status: CommandStatus,
        finished_ms: u64,
    ) -> Result<(), CommandError> {
        if self.read_only {
            return Err(CommandError::Persistence("read-only".to_owned()));
        }
        if let Some(rec) = self.commands.get_mut(&(
            home_id.as_str().to_owned(),
            actor_id.as_str().to_owned(),
            request_id.as_str().to_owned(),
        )) {
            rec.status = status;
            rec.finished_ms = Some(finished_ms);
        }
        Ok(())
    }

    fn upsert_observation(
        &mut self,
        _home_id: &HomeId,
        _channel_id: &ChannelId,
        _value: &PropertyValue,
        _source: ObservationSource,
        _revision: u64,
        _observed_ms: u64,
    ) -> Result<(), CommandError> {
        Ok(())
    }

    fn recover_interrupted_pending(
        &mut self,
        now_ms: u64,
    ) -> Result<Vec<CommandRecord>, CommandError> {
        let mut recovered = Vec::new();
        for rec in self.commands.values_mut() {
            if rec.status == CommandStatus::Pending {
                rec.status = CommandStatus::Unknown;
                rec.finished_ms = Some(now_ms);
                recovered.push(rec.clone());
            }
        }
        Ok(recovered)
    }
}

struct FakeTransport {
    lan_ok: HashMap<DeviceId, bool>,
    cloud_ok: HashMap<DeviceId, bool>,
    fail_write_after_send: bool,
    writes: Vec<(ObservationSource, DeviceId, ChannelId, PropertyValue)>,
    queries: Vec<(ObservationSource, DeviceId, ChannelId)>,
}

impl CommandTransport for FakeTransport {
    fn lan_available(&self, device_id: &DeviceId) -> bool {
        self.lan_ok.get(device_id).copied().unwrap_or(false)
    }

    fn cloud_available(&self, device_id: &DeviceId) -> bool {
        self.cloud_ok.get(device_id).copied().unwrap_or(false)
    }

    fn send_write(
        &mut self,
        source: ObservationSource,
        device_id: &DeviceId,
        channel_id: &ChannelId,
        value: &PropertyValue,
    ) -> Result<(), CommandError> {
        self.writes
            .push((source, device_id.clone(), channel_id.clone(), value.clone()));
        if self.fail_write_after_send {
            return Err(CommandError::Offline(device_id.clone()));
        }
        Ok(())
    }

    fn query_status(
        &mut self,
        source: ObservationSource,
        device_id: &DeviceId,
        channel_id: &ChannelId,
    ) -> Result<(), CommandError> {
        self.queries
            .push((source, device_id.clone(), channel_id.clone()));
        Ok(())
    }
}

fn channel(home: &HomeId, dev: &DeviceId, kind: ChannelKind, verified: bool) -> ChannelState {
    ChannelState {
        home_id: home.clone(),
        device_id: dev.clone(),
        kind,
        lan_verified: verified,
        cloud_verified: verified,
        int_range: None,
        observed_value: Some(PropertyValue::Bool(false)),
        observed_ms: Some(1_000),
        source: Some(ObservationSource::Lan),
        revision: 1,
        pending: None,
    }
}

fn cmd(
    home: &HomeId,
    actor: &UserId,
    req: &str,
    dev: &DeviceId,
    ch: &ChannelId,
    val: bool,
    expected_revision: Option<u64>,
) -> WriteCommand {
    WriteCommand {
        home_id: home.clone(),
        actor_id: actor.clone(),
        request_id: RequestId::new(req).expect("req"),
        device_id: dev.clone(),
        channel_id: ch.clone(),
        desired: PropertyValue::Bool(val),
        expected_revision,
    }
}

#[test]
fn wifi_loss_ip_change_invalid_key_and_missing_optional_dp() {
    let clock = FakeClock::new(1_000);
    let mut mgr = DeviceManager::new(ReconnectPolicy::default());
    let d1 = DeviceId::new("d1").expect("d1");
    mgr.register_module(
        d1.clone(),
        "vendor_1".to_owned(),
        Some("192.0.2.10".to_owned()),
        ConnectionState::Online,
    )
    .expect("reg");

    // Lost Wi-Fi -> offline with bounded retry decision.
    let mut auth = StubAuth {
        result: Err(AuthError::Unreachable),
    };
    let _ = mgr.attempt_reconnect(&d1, &clock, &mut auth).expect("rec");
    assert_eq!(mgr.module(&d1).expect("m").state, ConnectionState::Offline);

    // Invalid key / locked credential -> stays Locked and keeps stored IP.
    auth.result = Err(AuthError::Locked);
    let outcome = mgr.process_discovery_hint(
        DiscoveryHint {
            vendor_id: "vendor_1".to_owned(),
            addr: "192.0.2.99".to_owned(),
            protocol: Some("3.5".to_owned()),
            seen_ms: 2_000,
        },
        &clock,
        &mut auth,
    );
    assert!(matches!(
        outcome,
        AddressUpdateOutcome::RejectedKeepStored {
            reason: AuthError::Locked,
            ..
        }
    ));
    assert_eq!(
        mgr.module(&d1).expect("m").stored_addr.as_deref(),
        Some("192.0.2.10")
    );

    // Valid authenticated IP change updates address and restores Online.
    auth.result = Ok(());
    assert!(matches!(
        mgr.process_discovery_hint(
            DiscoveryHint {
                vendor_id: "vendor_1".to_owned(),
                addr: "192.0.2.42".to_owned(),
                protocol: Some("3.5".to_owned()),
                seen_ms: 3_000,
            },
            &clock,
            &mut auth,
        ),
        AddressUpdateOutcome::UpdatedAuthenticated { .. }
    ));
    assert_eq!(mgr.module(&d1).expect("m").state, ConnectionState::Online);

    // Missing optional DP (unknown/unverified) stays read-only.
    let h1 = HomeId::new("h1").expect("h1");
    let u = UserId::new("u1").expect("u1");
    let c_opt = ChannelId::new("c_opt").expect("c_opt");
    let mut engine = CommandEngine::new(EngineConfig::default());
    engine.register_channel(
        c_opt.clone(),
        channel(&h1, &d1, ChannelKind::Unknown, false),
    );
    let mut store = FakeStore::default();
    let tr = FakeTransport {
        lan_ok: HashMap::from([(d1.clone(), true)]),
        cloud_ok: HashMap::new(),
        fail_write_after_send: false,
        writes: Vec::new(),
        queries: Vec::new(),
    };
    assert!(matches!(
        engine.submit(
            cmd(&h1, &u, "opt_1", &d1, &c_opt, true, None),
            &clock,
            &mut store,
            &tr
        ),
        Err(CommandError::ReadOnly)
    ));
}

#[test]
fn wan_loss_vs_lan_loss_simultaneous_clients_and_no_duplicate_after_send() {
    // WAN down while LAN works -> LAN selected.
    assert_eq!(
        decide_cloud_fallback(false, true, true, false),
        FallbackDecision::UseLan
    );
    // LAN down pre-dispatch with verified cloud path -> cloud selected.
    assert_eq!(
        decide_cloud_fallback(false, false, true, true),
        FallbackDecision::UseCloudPreDispatch
    );
    // LAN write already dispatched -> never replay over cloud.
    assert_eq!(
        decide_cloud_fallback(true, false, true, true),
        FallbackDecision::NoReplayYieldUnknown
    );

    let clock = FakeClock::new(1_000);
    let h1 = HomeId::new("h1").expect("h1");
    let d1 = DeviceId::new("d1").expect("d1");
    let c1 = ChannelId::new("c1").expect("c1");
    let cli = UserId::new("u_cli").expect("cli");
    let desktop = UserId::new("u_desktop").expect("desk");
    let mobile = UserId::new("u_mobile").expect("mob");

    let mut engine = CommandEngine::new(EngineConfig {
        per_device_queue_limit: 4,
        confirm_timeout_ms: 500,
        query_timeout_ms: 500,
        event_buffer_capacity: 8,
    });
    engine.register_channel(c1.clone(), channel(&h1, &d1, ChannelKind::Switch, true));
    let mut store = FakeStore::default();
    let mut tr = FakeTransport {
        lan_ok: HashMap::from([(d1.clone(), true)]),
        cloud_ok: HashMap::from([(d1.clone(), true)]),
        fail_write_after_send: false,
        writes: Vec::new(),
        queries: Vec::new(),
    };

    // Simultaneous CLI, desktop, and mobile writes against revision 1.
    assert!(matches!(
        engine.submit(
            cmd(&h1, &cli, "req_cli", &d1, &c1, true, Some(1)),
            &clock,
            &mut store,
            &tr
        ),
        Ok(SubmitOutcome::Accepted { .. })
    ));
    engine.dispatch_ready(&clock, &mut store, &mut tr);
    engine
        .apply_report(
            ObservationReport {
                device_id: d1.clone(),
                channel_id: c1.clone(),
                value: PropertyValue::Bool(true),
                source: ObservationSource::Lan,
                observed_ms: 1_100,
            },
            &mut store,
        )
        .expect("apply");
    // Desktop with stale expected_revision=1 gets deterministic RevisionConflict.
    assert!(matches!(
        engine.submit(
            cmd(&h1, &desktop, "req_desk", &d1, &c1, false, Some(1)),
            &clock,
            &mut store,
            &tr
        ),
        Err(CommandError::RevisionConflict {
            expected: 1,
            actual: 2
        })
    ));
    // Mobile with fresh expected_revision=2 succeeds; disconnect after send yields Unknown with NO duplicate write.
    tr.fail_write_after_send = true;
    assert!(matches!(
        engine.submit(
            cmd(&h1, &mobile, "req_mob", &d1, &c1, false, Some(2)),
            &clock,
            &mut store,
            &tr
        ),
        Ok(SubmitOutcome::Accepted { .. })
    ));
    engine.dispatch_ready(&clock, &mut store, &mut tr);
    assert_eq!(tr.writes.len(), 2);
    assert_eq!(
        store
            .get_command(&h1, &mobile, &RequestId::new("req_mob").expect("r"))
            .expect("get")
            .expect("rec")
            .status,
        CommandStatus::Unknown
    );
}

#[test]
fn full_queue_slow_subscriber_and_read_only_storage_guard_dispatch() {
    let clock = FakeClock::new(1_000);
    let h1 = HomeId::new("h1").expect("h1");
    let d1 = DeviceId::new("d1").expect("d1");
    let d2 = DeviceId::new("d2").expect("d2");
    let c1 = ChannelId::new("c1").expect("c1");
    let c2 = ChannelId::new("c2").expect("c2");
    let u = UserId::new("u1").expect("u1");

    let mut engine = CommandEngine::new(EngineConfig {
        per_device_queue_limit: 1,
        confirm_timeout_ms: 500,
        query_timeout_ms: 500,
        event_buffer_capacity: 2,
    });
    engine.register_channel(c1.clone(), channel(&h1, &d1, ChannelKind::Switch, true));
    engine.register_channel(c2.clone(), channel(&h1, &d2, ChannelKind::Switch, true));

    let mut store = FakeStore::default();
    let mut tr = FakeTransport {
        lan_ok: HashMap::from([(d1.clone(), true), (d2.clone(), true)]),
        cloud_ok: HashMap::new(),
        fail_write_after_send: false,
        writes: Vec::new(),
        queries: Vec::new(),
    };

    // Fill d1 queue; second d1 command returns Busy while d2 still accepts and confirms.
    assert!(
        engine
            .submit(
                cmd(&h1, &u, "d1_a", &d1, &c1, true, None),
                &clock,
                &mut store,
                &tr
            )
            .is_ok()
    );
    assert!(matches!(
        engine.submit(
            cmd(&h1, &u, "d1_b", &d1, &c1, false, None),
            &clock,
            &mut store,
            &tr
        ),
        Err(CommandError::Busy { limit: 1, .. })
    ));
    assert!(
        engine
            .submit(
                cmd(&h1, &u, "d2_a", &d2, &c2, true, None),
                &clock,
                &mut store,
                &tr
            )
            .is_ok()
    );
    engine.dispatch_ready(&clock, &mut store, &mut tr);
    assert_eq!(tr.writes.len(), 2);

    // Overflow event ring for a slow subscriber (cursor=0) -> forces ResyncRequired without blocking d2.
    for ms in [1_010u64, 1_020, 1_030] {
        engine
            .apply_report(
                ObservationReport {
                    device_id: d2.clone(),
                    channel_id: c2.clone(),
                    value: PropertyValue::Bool(ms != 1_020),
                    source: ObservationSource::Lan,
                    observed_ms: ms,
                },
                &mut store,
            )
            .expect("report");
    }
    assert!(matches!(
        engine.poll_events(0),
        PollEvents::ResyncRequired { .. }
    ));

    // Read-only / failed persistence transaction -> no new write dispatched.
    store.read_only = true;
    let writes_before = tr.writes.len();
    assert!(matches!(
        engine.submit(
            cmd(&h1, &u, "ro_1", &d2, &c2, false, None),
            &clock,
            &mut store,
            &tr
        ),
        Err(CommandError::Persistence(_))
    ));
    engine.dispatch_ready(&clock, &mut store, &mut tr);
    assert_eq!(tr.writes.len(), writes_before);
}

#[test]
fn backup_and_restore_invalidates_sessions_and_reconciles_state() {
    let tmp = TempDir::new("backup");
    let src_path = tmp.path().join("live/tuyad.db");
    let backup_path = tmp.path().join("backups/tuyad.bak");
    let restored_path = tmp.path().join("clean/tuyad.db");

    ensure_private_dir(src_path.parent().expect("parent")).expect("mkdir");
    let conn = Connection::open(&src_path).expect("open live");
    configure_connection(&conn, true).expect("cfg");
    check_sqlite_capabilities(&conn).expect("caps");
    apply_migrations(&conn, &MIGRATIONS).expect("mig");
    conn.execute_batch(
        "INSERT INTO users VALUES ('u_owner','Owner','local://tuyad','owner');
         INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h1','H1','UTC','u_owner');
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','d1','v1','Dev1');
         INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified)
           VALUES ('h1','c1','d1','Light','switch',1,1);
         INSERT INTO observations VALUES ('h1','c1','true','lan',4,9000);
         INSERT INTO sessions VALUES (X'010203','u_owner',99999,NULL);
         INSERT INTO invitations (home_id,id,issuer_id,role,token_digest,expires_ms)
           VALUES ('h1','inv1','u_owner','guest',X'040506',99999);
         INSERT INTO commands (home_id,actor_id,request_id,channel_id,desired_json,status,created_ms)
           VALUES ('h1','u_owner','pending_1','c1','false','pending',8500);",
    )
    .expect("seed");

    backup_database(&conn, &backup_path).expect("backup");
    let summary = restore_database(&backup_path, &restored_path, 12_000).expect("restore");
    assert_eq!(summary.sessions_revoked, 1);
    assert_eq!(summary.invitations_revoked, 1);
    assert_eq!(summary.commands_marked_unknown, 1);
    assert_eq!(summary.observations_marked_stale, 1);

    let restored = Connection::open(&restored_path).expect("open restored");
    let cmd_status: String = restored
        .query_row(
            "SELECT status FROM commands WHERE request_id = 'pending_1';",
            [],
            |r| r.get(0),
        )
        .expect("cmd");
    let obs_ms: i64 = restored
        .query_row("SELECT observed_ms FROM observations;", [], |r| r.get(0))
        .expect("obs");
    assert_eq!(cmd_status, "unknown");
    assert_eq!(obs_ms, 0);
}

#[test]
fn diagnostics_and_committed_fixtures_contain_no_secrets_or_private_ips() {
    let secret_key = "SYNTHETIC_LOCAL_KEY_9988";
    let secret_token = "SYNTHETIC_SESSION_TOKEN_7766";
    let private_ip = "192.168.55.12";
    let account_email = "owner.example@invalid.test";
    let secrets = [secret_key, secret_token, private_ip, account_email];

    let h1 = HomeId::new("h1").expect("h1");
    let d1 = DeviceId::new("d1").expect("d1");
    let c1 = ChannelId::new("c1").expect("c1");
    let req = RequestId::new("req_diag").expect("req");
    let ch = Channel::new(
        c1.clone(),
        DisplayName::new("Light 1").expect("n"),
        ChannelKind::Switch,
        Some(1),
        true,
        None,
    )
    .expect("ch");
    let dev = Device::new(
        d1.clone(),
        h1,
        "vendor_long_1234".to_owned(),
        None,
        DisplayName::new("Module").expect("m"),
        ConnectionState::Online,
        vec![ch],
    )
    .expect("dev");

    let t1 = format_device_trace(&dev, &secrets);
    let t2 = format_command_trace(
        &req,
        &d1,
        &c1,
        &format!("key={secret_key} token={secret_token} ip={private_ip} mail={account_email}"),
        &secrets,
    );
    for secret in secrets {
        assert!(!t1.contains(secret));
        assert!(!t2.contains(secret));
    }

    // Verify committed fixtures never contain private LAN addresses or local key fields.
    let fixture_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../domain/fixtures");
    for entry in fs::read_dir(&fixture_dir).expect("read fixtures") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let text = fs::read_to_string(&path).expect("read fixture");
        for banned in ["local_key", "localKey", "192.168.", "10.0.", "access_token"] {
            assert!(
                !text.contains(banned),
                "found {banned} in {}",
                path.display()
            );
        }
    }
}
