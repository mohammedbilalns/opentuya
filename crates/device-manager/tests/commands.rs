use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use tuya_device_manager::{
    ChannelState, CommandEngine, CommandError, CommandRecord, CommandStatus, CommandStore,
    CommandTransport, EngineConfig, ObservationReport, PollEvents, StateEvent, SubmitOutcome,
    WriteCommand,
};
use tuya_domain::{
    ChannelId, ChannelKind, DeviceId, FakeClock, HomeId, ObservationSource, PropertyValue,
    RequestId, UserId,
};
use tuya_storage::{
    MIGRATIONS, StoredCommand, StoredCommandStatus, StoredObservation, apply_migrations,
    check_sqlite_capabilities, configure_connection, finish_command, get_command,
    insert_pending_command, mark_interrupted_pending_unknown, upsert_observation,
};

struct SqliteStore {
    conn: Connection,
    fail_insert: bool,
}

impl SqliteStore {
    fn new() -> Self {
        let conn = Connection::open_in_memory().expect("open memory db");
        configure_connection(&conn, false).expect("configure");
        check_sqlite_capabilities(&conn).expect("capabilities");
        apply_migrations(&conn, &MIGRATIONS).expect("migrate");
        conn.execute_batch(
            "INSERT INTO users VALUES ('u_owner','Owner','local://tuyad','owner');
             INSERT INTO users VALUES ('u_guest','Guest','idp','guest');
             INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h1','H1','UTC','u_owner');
             INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','d1','v1','Dev1');
             INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','d2','v2','Dev2');
             INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,cloud_code,lan_verified,cloud_verified) VALUES
               ('h1','c1','d1','Light 1','switch',1,'switch_1',1,1),
               ('h1','c2','d1','Light 2','switch',2,'switch_2',1,0),
               ('h1','c3','d2','Hall','switch',1,'switch_1',1,0),
               ('h1','c_ro','d1','Timer','unknown',7,NULL,0,0);",
        )
        .expect("seed");
        Self {
            conn,
            fail_insert: false,
        }
    }
}

fn to_domain_status(s: StoredCommandStatus) -> CommandStatus {
    match s {
        StoredCommandStatus::Pending => CommandStatus::Pending,
        StoredCommandStatus::Confirmed => CommandStatus::Confirmed,
        StoredCommandStatus::Failed => CommandStatus::Failed,
        StoredCommandStatus::Unknown => CommandStatus::Unknown,
        StoredCommandStatus::Cancelled => CommandStatus::Cancelled,
    }
}

fn to_stored_status(s: CommandStatus) -> StoredCommandStatus {
    match s {
        CommandStatus::Pending => StoredCommandStatus::Pending,
        CommandStatus::Confirmed => StoredCommandStatus::Confirmed,
        CommandStatus::Failed => StoredCommandStatus::Failed,
        CommandStatus::Unknown => StoredCommandStatus::Unknown,
        CommandStatus::Cancelled => StoredCommandStatus::Cancelled,
    }
}

fn value_to_json(v: &PropertyValue) -> String {
    match v {
        PropertyValue::Bool(b) => b.to_string(),
        PropertyValue::Integer(n) => n.to_string(),
        PropertyValue::Text(s) => format!("\"{s}\""),
    }
}

fn json_to_value(raw: &str) -> PropertyValue {
    match raw {
        "true" => PropertyValue::Bool(true),
        "false" => PropertyValue::Bool(false),
        other => other.parse::<i64>().map_or_else(
            |_| PropertyValue::Text(other.trim_matches('"').to_owned()),
            PropertyValue::Integer,
        ),
    }
}

impl CommandStore for SqliteStore {
    fn may_control(
        &self,
        home_id: &HomeId,
        actor_id: &UserId,
        channel_id: &ChannelId,
        now_ms: u64,
    ) -> Result<bool, CommandError> {
        let rows = tuya_storage::list_authorized_channels(
            &self.conn,
            home_id,
            actor_id,
            i64::try_from(now_ms).unwrap_or(i64::MAX),
        )
        .map_err(|e| CommandError::Persistence(e.to_string()))?;
        Ok(rows.iter().any(|r| &r.id == channel_id && r.may_control))
    }

    fn get_command(
        &self,
        home_id: &HomeId,
        actor_id: &UserId,
        request_id: &RequestId,
    ) -> Result<Option<CommandRecord>, CommandError> {
        let stored = get_command(&self.conn, home_id, actor_id, request_id.as_str())
            .map_err(|e| CommandError::Persistence(e.to_string()))?;
        stored
            .map(|s| {
                Ok(CommandRecord {
                    home_id: HomeId::new(s.home_id)
                        .map_err(|e| CommandError::Persistence(e.to_string()))?,
                    actor_id: UserId::new(s.actor_id)
                        .map_err(|e| CommandError::Persistence(e.to_string()))?,
                    request_id: RequestId::new(s.request_id)
                        .map_err(|e| CommandError::Persistence(e.to_string()))?,
                    channel_id: ChannelId::new(s.channel_id)
                        .map_err(|e| CommandError::Persistence(e.to_string()))?,
                    expected_revision: s.expected_revision,
                    desired: json_to_value(&s.desired_json),
                    status: to_domain_status(s.status),
                    created_ms: s.created_ms,
                    finished_ms: s.finished_ms,
                })
            })
            .transpose()
    }

    fn insert_pending(&mut self, record: &CommandRecord) -> Result<(), CommandError> {
        if self.fail_insert {
            return Err(CommandError::Persistence("read-only db".to_owned()));
        }
        insert_pending_command(
            &self.conn,
            &StoredCommand {
                home_id: record.home_id.to_string(),
                actor_id: record.actor_id.to_string(),
                request_id: record.request_id.to_string(),
                channel_id: record.channel_id.to_string(),
                expected_revision: record.expected_revision,
                desired_json: value_to_json(&record.desired),
                status: StoredCommandStatus::Pending,
                created_ms: record.created_ms,
                finished_ms: None,
            },
        )
        .map_err(|e| CommandError::Persistence(e.to_string()))
    }

    fn finish_command(
        &mut self,
        home_id: &HomeId,
        actor_id: &UserId,
        request_id: &RequestId,
        status: CommandStatus,
        finished_ms: u64,
    ) -> Result<(), CommandError> {
        finish_command(
            &self.conn,
            home_id.as_str(),
            actor_id.as_str(),
            request_id.as_str(),
            to_stored_status(status),
            finished_ms,
        )
        .map_err(|e| CommandError::Persistence(e.to_string()))
    }

    fn upsert_observation(
        &mut self,
        home_id: &HomeId,
        channel_id: &ChannelId,
        value: &PropertyValue,
        source: ObservationSource,
        revision: u64,
        observed_ms: u64,
    ) -> Result<(), CommandError> {
        upsert_observation(
            &self.conn,
            home_id,
            channel_id,
            &StoredObservation {
                value_json: value_to_json(value),
                source,
                revision,
                observed_ms,
            },
        )
        .map_err(|e| CommandError::Persistence(e.to_string()))
    }

    fn recover_interrupted_pending(
        &mut self,
        now_ms: u64,
    ) -> Result<Vec<CommandRecord>, CommandError> {
        let rows = mark_interrupted_pending_unknown(&mut self.conn, now_ms)
            .map_err(|e| CommandError::Persistence(e.to_string()))?;
        rows.into_iter()
            .map(|s| {
                Ok(CommandRecord {
                    home_id: HomeId::new(s.home_id)
                        .map_err(|e| CommandError::Persistence(e.to_string()))?,
                    actor_id: UserId::new(s.actor_id)
                        .map_err(|e| CommandError::Persistence(e.to_string()))?,
                    request_id: RequestId::new(s.request_id)
                        .map_err(|e| CommandError::Persistence(e.to_string()))?,
                    channel_id: ChannelId::new(s.channel_id)
                        .map_err(|e| CommandError::Persistence(e.to_string()))?,
                    expected_revision: s.expected_revision,
                    desired: json_to_value(&s.desired_json),
                    status: CommandStatus::Unknown,
                    created_ms: s.created_ms,
                    finished_ms: s.finished_ms,
                })
            })
            .collect()
    }
}

#[derive(Default)]
struct FakeTransport {
    lan_down: HashSet<DeviceId>,
    cloud_up: HashSet<DeviceId>,
    writes: Vec<(ObservationSource, DeviceId, ChannelId, PropertyValue)>,
    queries: Vec<(ObservationSource, DeviceId, ChannelId)>,
    fail_lan_send: HashMap<DeviceId, CommandError>,
}

impl CommandTransport for FakeTransport {
    fn lan_available(&self, device_id: &DeviceId) -> bool {
        !self.lan_down.contains(device_id)
    }

    fn cloud_available(&self, device_id: &DeviceId) -> bool {
        self.cloud_up.contains(device_id)
    }

    fn send_write(
        &mut self,
        source: ObservationSource,
        device_id: &DeviceId,
        channel_id: &ChannelId,
        value: &PropertyValue,
    ) -> Result<(), CommandError> {
        if source == ObservationSource::Lan
            && let Some(err) = self.fail_lan_send.get(device_id)
        {
            return Err(err.clone());
        }
        self.writes
            .push((source, device_id.clone(), channel_id.clone(), value.clone()));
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

fn setup_engine(limit: usize, event_cap: usize) -> CommandEngine {
    let mut engine = CommandEngine::new(EngineConfig {
        per_device_queue_limit: limit,
        confirm_timeout_ms: 2_000,
        query_timeout_ms: 1_000,
        event_buffer_capacity: event_cap,
    });
    let h1 = HomeId::new("h1").expect("h1");
    let d1 = DeviceId::new("d1").expect("d1");
    let d2 = DeviceId::new("d2").expect("d2");
    for (ch, dev, kind, lan_v, cloud_v) in [
        ("c1", &d1, ChannelKind::Switch, true, true),
        ("c2", &d1, ChannelKind::Switch, true, false),
        ("c3", &d2, ChannelKind::Switch, true, false),
        ("c_ro", &d1, ChannelKind::Unknown, false, false),
    ] {
        engine.register_channel(
            ChannelId::new(ch).expect("ch"),
            ChannelState {
                home_id: h1.clone(),
                device_id: dev.clone(),
                kind,
                lan_verified: lan_v,
                cloud_verified: cloud_v,
                int_range: None,
                observed_value: Some(PropertyValue::Bool(false)),
                observed_ms: Some(1_000),
                source: Some(ObservationSource::Lan),
                revision: 1,
                pending: None,
            },
        );
    }
    engine
}

fn cmd(
    req: &str,
    actor: &str,
    dev: &str,
    ch: &str,
    desired: PropertyValue,
    exp_rev: Option<u64>,
) -> WriteCommand {
    WriteCommand {
        home_id: HomeId::new("h1").expect("h1"),
        actor_id: UserId::new(actor).expect("actor"),
        request_id: RequestId::new(req).expect("req"),
        device_id: DeviceId::new(dev).expect("dev"),
        channel_id: ChannelId::new(ch).expect("ch"),
        desired,
        expected_revision: exp_rev,
    }
}

#[test]
fn validates_permissions_types_revisions_dedupe_and_persistence_before_dispatch() {
    let mut store = SqliteStore::new();
    let mut transport = FakeTransport::default();
    let clock = FakeClock::new(2_000);
    let mut engine = setup_engine(2, 16);

    // Unauthorized guest and read-only/invalid value rejected.
    assert_eq!(
        engine.submit(
            cmd(
                "r_forbid",
                "u_guest",
                "d1",
                "c1",
                PropertyValue::Bool(true),
                Some(1)
            ),
            &clock,
            &mut store,
            &transport,
        ),
        Err(CommandError::Forbidden)
    );
    assert_eq!(
        engine.submit(
            cmd(
                "r_ro",
                "u_owner",
                "d1",
                "c_ro",
                PropertyValue::Bool(true),
                None
            ),
            &clock,
            &mut store,
            &transport,
        ),
        Err(CommandError::ReadOnly)
    );
    assert!(matches!(
        engine.submit(
            cmd(
                "r_type",
                "u_owner",
                "d1",
                "c1",
                PropertyValue::Integer(5),
                None
            ),
            &clock,
            &mut store,
            &transport,
        ),
        Err(CommandError::InvalidValue(_))
    ));
    assert_eq!(
        engine.submit(
            cmd(
                "r_stale",
                "u_owner",
                "d1",
                "c1",
                PropertyValue::Bool(true),
                Some(99)
            ),
            &clock,
            &mut store,
            &transport,
        ),
        Err(CommandError::RevisionConflict {
            expected: 99,
            actual: 1
        })
    );

    // Persistence failure blocks enqueue and dispatch.
    store.fail_insert = true;
    assert!(matches!(
        engine.submit(
            cmd(
                "r_nodb",
                "u_owner",
                "d1",
                "c1",
                PropertyValue::Bool(true),
                Some(1)
            ),
            &clock,
            &mut store,
            &transport,
        ),
        Err(CommandError::Persistence(_))
    ));
    store.fail_insert = false;
    assert_eq!(engine.queue_len(&DeviceId::new("d1").expect("d1")), 0);

    // Valid write persists before dispatch; identical replay deduplicates; conflict rejected.
    assert_eq!(
        engine
            .submit(
                cmd(
                    "r1",
                    "u_owner",
                    "d1",
                    "c1",
                    PropertyValue::Bool(true),
                    Some(1)
                ),
                &clock,
                &mut store,
                &transport,
            )
            .expect("submit"),
        SubmitOutcome::Accepted {
            request_id: RequestId::new("r1").expect("r1")
        }
    );
    assert_eq!(
        engine
            .submit(
                cmd(
                    "r1",
                    "u_owner",
                    "d1",
                    "c1",
                    PropertyValue::Bool(true),
                    Some(1)
                ),
                &clock,
                &mut store,
                &transport,
            )
            .expect("dedupe"),
        SubmitOutcome::Deduplicated {
            request_id: RequestId::new("r1").expect("r1"),
            status: CommandStatus::Pending,
        }
    );
    assert!(matches!(
        engine.submit(
            cmd(
                "r1",
                "u_owner",
                "d1",
                "c1",
                PropertyValue::Bool(false),
                Some(1)
            ),
            &clock,
            &mut store,
            &transport,
        ),
        Err(CommandError::RequestIdConflict(_))
    ));

    engine.dispatch_ready(&clock, &mut store, &mut transport);
    assert_eq!(transport.writes.len(), 1);
    // Observed state remains false while pending intent is true.
    let st = engine
        .channel_state(&ChannelId::new("c1").expect("c1"))
        .expect("c1");
    assert_eq!(st.observed_value, Some(PropertyValue::Bool(false)));
    assert_eq!(
        st.pending.as_ref().map(|p| &p.desired),
        Some(&PropertyValue::Bool(true))
    );
}

#[test]
fn queues_are_bounded_per_device_and_independent_devices_progress_concurrently() {
    let mut store = SqliteStore::new();
    let mut transport = FakeTransport::default();
    let clock = FakeClock::new(2_000);
    let mut engine = setup_engine(1, 16);

    engine
        .submit(
            cmd(
                "r_d1_1",
                "u_owner",
                "d1",
                "c1",
                PropertyValue::Bool(true),
                None,
            ),
            &clock,
            &mut store,
            &transport,
        )
        .expect("d1 fits");
    assert!(matches!(
        engine.submit(
            cmd(
                "r_d1_2",
                "u_owner",
                "d1",
                "c2",
                PropertyValue::Bool(true),
                None
            ),
            &clock,
            &mut store,
            &transport,
        ),
        Err(CommandError::Busy { limit: 1, .. })
    ));

    // Device d2 accepts and dispatches concurrently even while d1's queue is full.
    engine
        .submit(
            cmd(
                "r_d2_1",
                "u_owner",
                "d2",
                "c3",
                PropertyValue::Bool(true),
                None,
            ),
            &clock,
            &mut store,
            &transport,
        )
        .expect("d2 accepted");
    engine.dispatch_ready(&clock, &mut store, &mut transport);
    assert_eq!(transport.writes.len(), 2);
}

#[test]
fn queries_once_returns_unknown_and_never_replays_lan_write_on_cloud() {
    let mut store = SqliteStore::new();
    let mut transport = FakeTransport::default();
    let d1 = DeviceId::new("d1").expect("d1");
    transport.cloud_up.insert(d1.clone());
    let clock = FakeClock::new(2_000);
    let mut engine = setup_engine(4, 16);

    engine
        .submit(
            cmd(
                "r_timeout",
                "u_owner",
                "d1",
                "c1",
                PropertyValue::Bool(true),
                None,
            ),
            &clock,
            &mut store,
            &transport,
        )
        .expect("submit");
    engine.dispatch_ready(&clock, &mut store, &mut transport);
    assert_eq!(transport.writes.len(), 1);
    assert_eq!(transport.writes[0].0, ObservationSource::Lan);

    // First timeout triggers exactly one status query.
    clock.advance_ms(2_000);
    engine.tick_deadlines(&clock, &mut store, &mut transport);
    assert_eq!(transport.queries.len(), 1);
    assert!(engine.in_flight(&d1).is_some());

    // Second timeout yields Unknown without replaying via cloud.
    clock.advance_ms(1_000);
    engine.tick_deadlines(&clock, &mut store, &mut transport);
    assert!(engine.in_flight(&d1).is_none());
    assert_eq!(transport.writes.len(), 1, "no cloud replay allowed");
    assert_eq!(
        store
            .get_command(
                &HomeId::new("h1").expect("h1"),
                &UserId::new("u_owner").expect("u"),
                &RequestId::new("r_timeout").expect("r"),
            )
            .expect("read")
            .map(|r| r.status),
        Some(CommandStatus::Unknown)
    );

    // Late confirmation updates observed state so UI eventually receives truth.
    engine
        .apply_report(
            ObservationReport {
                device_id: d1,
                channel_id: ChannelId::new("c1").expect("c1"),
                value: PropertyValue::Bool(true),
                source: ObservationSource::Lan,
                observed_ms: 5_500,
            },
            &mut store,
        )
        .expect("apply late");
    assert_eq!(
        engine
            .channel_state(&ChannelId::new("c1").expect("c1"))
            .and_then(|s| s.observed_value.clone()),
        Some(PropertyValue::Bool(true))
    );
}

#[test]
fn merges_partial_rapid_out_of_order_reports_and_resyncs_slow_subscriber() {
    let mut store = SqliteStore::new();
    let mut engine = setup_engine(4, 2);
    let d1 = DeviceId::new("d1").expect("d1");
    let c1 = ChannelId::new("c1").expect("c1");
    let c2 = ChannelId::new("c2").expect("c2");

    // Partial update on c1 leaves c2 intact.
    assert!(
        engine
            .apply_report(
                ObservationReport {
                    device_id: d1.clone(),
                    channel_id: c1.clone(),
                    value: PropertyValue::Bool(true),
                    source: ObservationSource::Lan,
                    observed_ms: 2_000,
                },
                &mut store,
            )
            .expect("c1 on")
    );
    assert_eq!(
        engine
            .channel_state(&c2)
            .and_then(|s| s.observed_value.clone()),
        Some(PropertyValue::Bool(false))
    );

    // Out-of-order older snapshot is ignored.
    assert!(
        !engine
            .apply_report(
                ObservationReport {
                    device_id: d1.clone(),
                    channel_id: c1.clone(),
                    value: PropertyValue::Bool(false),
                    source: ObservationSource::Cloud,
                    observed_ms: 1_500,
                },
                &mut store,
            )
            .expect("stale ignored")
    );
    assert_eq!(
        engine
            .channel_state(&c1)
            .and_then(|s| s.observed_value.clone()),
        Some(PropertyValue::Bool(true))
    );

    // Rapid updates overflow the capacity-2 event ring buffer, forcing ResyncRequired.
    for (ts, val) in [(2_001, false), (2_002, true)] {
        engine
            .apply_report(
                ObservationReport {
                    device_id: d1.clone(),
                    channel_id: c1.clone(),
                    value: PropertyValue::Bool(val),
                    source: ObservationSource::Lan,
                    observed_ms: ts,
                },
                &mut store,
            )
            .expect("rapid");
    }
    match engine.poll_events(0) {
        PollEvents::ResyncRequired { snapshot, .. } => {
            let c1_snap = snapshot
                .iter()
                .find(|(id, _)| id == &c1)
                .expect("c1 present");
            assert_eq!(c1_snap.1.observed_value, Some(PropertyValue::Bool(true)));
            assert_eq!(c1_snap.1.revision, 4);
        }
        other => panic!("expected ResyncRequired, got {other:?}"),
    }
    let _ = StateEvent::Observed {
        channel_id: c1,
        value: PropertyValue::Bool(true),
        source: ObservationSource::Lan,
        revision: 4,
        observed_ms: 2_002,
    };
}

#[test]
fn restart_marks_pending_unknown_and_reconciles_without_repeating_write() {
    let mut store = SqliteStore::new();
    let mut transport = FakeTransport::default();
    let clock = FakeClock::new(2_000);
    let mut engine = setup_engine(4, 16);

    engine
        .submit(
            cmd(
                "r_crash",
                "u_owner",
                "d1",
                "c1",
                PropertyValue::Bool(true),
                None,
            ),
            &clock,
            &mut store,
            &transport,
        )
        .expect("submit");
    drop(engine);

    // Fresh engine restarts while r_crash is still pending in SQLite.
    let mut restarted = setup_engine(4, 16);
    clock.advance_ms(5_000);
    let recovered = restarted
        .recover_after_restart(&clock, &mut store, &mut transport)
        .expect("recover");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].status, CommandStatus::Unknown);
    assert_eq!(
        transport.writes.len(),
        0,
        "must never replay write on restart"
    );
    assert_eq!(transport.queries.len(), 1, "must reconcile read-only");
}
