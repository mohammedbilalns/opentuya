use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use rusqlite::Connection;
use tuya_automation::{
    Action, ActionExecutor, ActionOutcome, Automation, AutomationEngine, AutomationError,
    AutomationKind, Condition, ExecutionRequest, GeoLocation, RunStatus, ScheduleDecision,
    SolarEvent, Trigger, TriggerKind, countdown_due, daily_schedule_due, get_automation, list_runs,
    preview_scene, save_automation, sensor_matches, set_paused, solar_event_due,
    sunrise_sunset_utc,
};
use tuya_domain::{ChannelId, HomeId, PropertyValue, UserId};
use tuya_storage::{
    MIGRATIONS, MeterSample, SCHEMA_VERSION, apply_migrations, check_sqlite_capabilities,
    compute_daily_total, configure_connection, record_meter_sample,
};

struct RecordingExecutor {
    calls: Vec<(String, ChannelId, PropertyValue)>,
}

impl ActionExecutor for RecordingExecutor {
    fn execute_action(
        &mut self,
        request_id: &str,
        channel_id: &ChannelId,
        desired: &PropertyValue,
    ) -> (ActionOutcome, String) {
        self.calls
            .push((request_id.to_owned(), channel_id.clone(), desired.clone()));
        (ActionOutcome::Confirmed, "ok".to_owned())
    }
}

fn setup_db() -> Connection {
    let conn = Connection::open_in_memory().expect("open db");
    configure_connection(&conn, false).expect("configure");
    check_sqlite_capabilities(&conn).expect("capabilities");
    assert_eq!(
        apply_migrations(&conn, &MIGRATIONS).expect("migrate"),
        SCHEMA_VERSION
    );
    conn.execute_batch(
        "INSERT INTO users VALUES ('u_owner','Owner','local://tuyad','owner');
         INSERT INTO users VALUES ('u_guest','Guest','idp','guest');
         INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h1','H1','Asia/Kolkata','u_owner');
         INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h2','H2','America/New_York','u_owner');
         INSERT INTO members VALUES ('h1','u_guest','guest',NULL);
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','d1','v1','Dev1');
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h2','d2','v2','Dev2');
         INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified) VALUES
           ('h1','c1','d1','Porch','switch',1,1),
           ('h1','c2','d1','Hall','switch',2,1),
           ('h1','m1','d1','Power Meter','meter',19,1),
           ('h1','m_unver','d1','Raw DP','meter',20,0),
           ('h2','c1','d2','Other Home Light','switch',1,1);
         INSERT INTO grants VALUES ('h1','u_guest','c1','control');
         INSERT INTO grants VALUES ('h1','u_guest','c2','view');",
    )
    .expect("seed");
    conn
}

fn ms_of(tz_name: &str, y: i16, m: i8, d: i8, hh: i8, mm: i8) -> i64 {
    let tz = TimeZone::get(tz_name).expect("tz");
    let ts = tz
        .to_ambiguous_zoned_datetime(Date::constant(y, m, d).at(hh, mm, 0, 0))
        .compatible()
        .expect("zoned")
        .timestamp();
    ts.as_millisecond()
}

#[test]
fn scene_preview_dry_run_pause_global_stop_and_history() {
    let conn = setup_db();
    let h1 = HomeId::new("h1").expect("h1");
    let c1 = ChannelId::new("c1").expect("c1");
    let c2 = ChannelId::new("c2").expect("c2");
    let owner = UserId::new("u_owner").expect("owner");
    conn.execute(
        "INSERT INTO observations VALUES ('h1','c1',?1,'lan',1,1000);",
        [serde_json::to_string(&PropertyValue::Bool(false)).expect("json")],
    )
    .expect("obs");

    let scene = Automation {
        home_id: h1.clone(),
        id: "scene_evening".to_owned(),
        name: "Evening".to_owned(),
        kind: AutomationKind::Scene,
        creator_id: owner,
        enabled: true,
        paused: false,
        cooldown_ms: 0,
        max_chain_depth: 2,
        skip_missed: true,
        created_ms: 1_000,
        triggers: vec![Trigger {
            id: "t1".to_owned(),
            kind: TriggerKind::Manual,
            spec_json: "{}".to_owned(),
        }],
        conditions: Vec::new(),
        actions: vec![
            Action {
                channel_id: c1.clone(),
                desired: PropertyValue::Bool(true),
            },
            Action {
                channel_id: c2.clone(),
                desired: PropertyValue::Bool(false),
            },
        ],
    };
    save_automation(&conn, &scene).expect("save scene");

    // Cross-home action FK must fail.
    let mut bad = scene.clone();
    bad.id = "scene_cross".to_owned();
    bad.name = "Cross".to_owned();
    bad.home_id = HomeId::new("h2").expect("h2");
    bad.actions = vec![Action {
        channel_id: c2,
        desired: PropertyValue::Bool(true),
    }];
    assert!(save_automation(&conn, &bad).is_err());

    let preview = preview_scene(&conn, &h1, "scene_evening").expect("preview");
    assert_eq!(preview.items.len(), 2);
    assert_eq!(preview.items[0].channel_id, c1);
    assert!(preview.items[0].current_value_json.is_some());
    assert!(preview.items[1].current_value_json.is_none());

    let mut engine = AutomationEngine::new(4);
    let mut exec = RecordingExecutor { calls: Vec::new() };

    let dry = engine
        .execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "scene_evening".to_owned(),
                occurrence_key: "dry1".to_owned(),
                now_ms: 2_000,
                chain_depth: 0,
                dry_run: true,
            },
            &mut exec,
        )
        .expect("dry run");
    assert!(dry.dry_run);
    assert_eq!(dry.status, RunStatus::Succeeded);
    assert_eq!(exec.calls.len(), 0);
    assert_eq!(dry.results.len(), 2);

    // Pause stops execution without deleting the scene.
    set_paused(&conn, &h1, "scene_evening", true).expect("pause");
    let paused_run = engine
        .execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "scene_evening".to_owned(),
                occurrence_key: "p1".to_owned(),
                now_ms: 2_100,
                chain_depth: 0,
                dry_run: false,
            },
            &mut exec,
        )
        .expect("paused");
    assert_eq!(paused_run.status, RunStatus::Skipped);
    assert_eq!(exec.calls.len(), 0);

    // Resume and run live, then verify global stop blocks further runs.
    set_paused(&conn, &h1, "scene_evening", false).expect("resume");
    let live = engine
        .execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "scene_evening".to_owned(),
                occurrence_key: "live1".to_owned(),
                now_ms: 3_000,
                chain_depth: 0,
                dry_run: false,
            },
            &mut exec,
        )
        .expect("live");
    assert_eq!(live.status, RunStatus::Succeeded);
    assert_eq!(exec.calls.len(), 2);

    // Duplicate occurrence key is rejected.
    assert!(matches!(
        engine.execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "scene_evening".to_owned(),
                occurrence_key: "live1".to_owned(),
                now_ms: 4_000,
                chain_depth: 0,
                dry_run: false,
            },
            &mut exec,
        ),
        Err(AutomationError::DuplicateOccurrence(_))
    ));

    engine.set_global_stop(true);
    assert!(matches!(
        engine.execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "scene_evening".to_owned(),
                occurrence_key: "stopped".to_owned(),
                now_ms: 5_000,
                chain_depth: 0,
                dry_run: false,
            },
            &mut exec,
        ),
        Err(AutomationError::GlobalStopActive)
    ));
    assert_eq!(
        list_runs(&conn, &h1, "scene_evening").expect("runs").len(),
        3
    );
}

#[test]
fn iana_schedules_dst_transitions_missed_sleep_countdown_and_solar() {
    // Asia/Kolkata (UTC+05:30): 07:00 IST == 01:30 UTC.
    let ist_date = Date::constant(2026, 6, 15);
    let ist_time = Time::constant(7, 0, 0, 0);
    let ist_ms = ms_of("Asia/Kolkata", 2026, 6, 15, 7, 0);
    assert!(matches!(
        daily_schedule_due("Asia/Kolkata", ist_date, ist_time, ist_ms, 60_000, true).expect("ist"),
        ScheduleDecision::Due { .. }
    ));
    // Missed after sleep is skipped by default.
    assert_eq!(
        daily_schedule_due(
            "Asia/Kolkata",
            ist_date,
            ist_time,
            ist_ms + 300_000,
            60_000,
            true
        )
        .expect("missed"),
        ScheduleDecision::SkippedMissed
    );

    // America/New_York spring-forward 2026-03-08 02:30 does not exist -> skipped.
    assert_eq!(
        daily_schedule_due(
            "America/New_York",
            Date::constant(2026, 3, 8),
            Time::constant(2, 30, 0, 0),
            ms_of("America/New_York", 2026, 3, 8, 3, 0),
            60_000,
            true
        )
        .expect("gap"),
        ScheduleDecision::SkippedNonexistent
    );

    // America/New_York fall-back 2026-11-01 01:30 repeats -> same occurrence key, runs once.
    let fall_date = Date::constant(2026, 11, 1);
    let fall_time = Time::constant(1, 30, 0, 0);
    let first_0130 = ms_of("America/New_York", 2026, 11, 1, 1, 30);
    let second_0130 = first_0130 + 3_600_000;
    let d1 = daily_schedule_due(
        "America/New_York",
        fall_date,
        fall_time,
        first_0130,
        7_200_000,
        true,
    )
    .expect("fold 1");
    let d2 = daily_schedule_due(
        "America/New_York",
        fall_date,
        fall_time,
        second_0130,
        7_200_000,
        true,
    )
    .expect("fold 2");
    assert_eq!(d1, d2);
    assert!(matches!(d1, ScheduleDecision::Due { .. }));
    // With normal 60s grace window, second occurrence is skipped as missed.
    assert_eq!(
        daily_schedule_due(
            "America/New_York",
            fall_date,
            fall_time,
            second_0130,
            60_000,
            true
        )
        .expect("fold grace"),
        ScheduleDecision::SkippedMissed
    );

    // Countdown and sensor trigger checks.
    assert!(matches!(
        countdown_due(1_000, 30_000, 31_000, 5_000, true).expect("cd"),
        ScheduleDecision::Due { .. }
    ));
    assert!(sensor_matches(
        &PropertyValue::Bool(true),
        &PropertyValue::Bool(true)
    ));
    assert!(!sensor_matches(
        &PropertyValue::Bool(false),
        &PropertyValue::Bool(true)
    ));

    // Solar sunrise/sunset for Bengaluru (12.97N, 77.59E) on 2026-06-21.
    let loc = GeoLocation::new(12.97, 77.59).expect("loc");
    let (rise, set) = sunrise_sunset_utc(Date::constant(2026, 6, 21), loc).expect("solar");
    let rise_ist = rise.to_zoned_datetime(TimeZone::get("Asia/Kolkata").expect("ist"));
    let set_ist = set.to_zoned_datetime(TimeZone::get("Asia/Kolkata").expect("ist"));
    assert_eq!(rise_ist.hour(), 5);
    assert_eq!(set_ist.hour(), 18);
    let set_ms = set.as_millisecond();
    assert!(matches!(
        solar_event_due(
            SolarEvent::Sunset,
            Date::constant(2026, 6, 21),
            loc,
            -15,
            set_ms - 15 * 60_000,
            60_000,
            true
        )
        .expect("solar due"),
        ScheduleDecision::Due { .. }
    ));
}

#[test]
fn conditions_cooldown_chain_limit_queue_bound_and_creator_revocation() {
    let conn = setup_db();
    let h1 = HomeId::new("h1").expect("h1");
    let c1 = ChannelId::new("c1").expect("c1");
    let c2 = ChannelId::new("c2").expect("c2");
    let guest = UserId::new("u_guest").expect("guest");

    let rule = Automation {
        home_id: h1.clone(),
        id: "r1".to_owned(),
        name: "Guest Porch".to_owned(),
        kind: AutomationKind::Rule,
        creator_id: guest,
        enabled: true,
        paused: false,
        cooldown_ms: 10_000,
        max_chain_depth: 2,
        skip_missed: true,
        created_ms: 1_000,
        triggers: vec![Trigger {
            id: "tr1".to_owned(),
            kind: TriggerKind::Sensor,
            spec_json: "{\"channel\":\"c2\"}".to_owned(),
        }],
        conditions: vec![Condition {
            id: "cond1".to_owned(),
            channel_id: c2,
            expected: PropertyValue::Bool(true),
            max_age_ms: 5_000,
        }],
        actions: vec![Action {
            channel_id: c1,
            desired: PropertyValue::Bool(true),
        }],
    };
    save_automation(&conn, &rule).expect("save rule");

    let mut engine = AutomationEngine::new(1);
    let mut exec = RecordingExecutor { calls: Vec::new() };

    // Missing observation -> treated as unknown and skipped.
    let miss = engine
        .execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "r1".to_owned(),
                occurrence_key: "o_miss".to_owned(),
                now_ms: 10_000,
                chain_depth: 0,
                dry_run: false,
            },
            &mut exec,
        )
        .expect("missing obs");
    assert_eq!(miss.status, RunStatus::Skipped);
    assert!(miss.detail.contains("unknown"));

    // Stale observation -> skipped as unknown.
    conn.execute(
        "INSERT INTO observations VALUES ('h1','c2',?1,'lan',1,1000);",
        [serde_json::to_string(&PropertyValue::Bool(true)).expect("json")],
    )
    .expect("obs");
    let stale = engine
        .execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "r1".to_owned(),
                occurrence_key: "o_stale".to_owned(),
                now_ms: 10_000,
                chain_depth: 0,
                dry_run: false,
            },
            &mut exec,
        )
        .expect("stale obs");
    assert_eq!(stale.status, RunStatus::Skipped);
    assert!(stale.detail.contains("stale"));

    // Fresh observation -> runs, then cooldown skips immediate follow-up.
    conn.execute(
        "UPDATE observations SET observed_ms = 9000 WHERE home_id = 'h1' AND channel_id = 'c2';",
        [],
    )
    .expect("fresh");
    let ok = engine
        .execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "r1".to_owned(),
                occurrence_key: "o_ok".to_owned(),
                now_ms: 10_000,
                chain_depth: 0,
                dry_run: false,
            },
            &mut exec,
        )
        .expect("ok");
    assert_eq!(ok.status, RunStatus::Succeeded);
    assert_eq!(exec.calls.len(), 1);

    let cd = engine
        .execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "r1".to_owned(),
                occurrence_key: "o_cd".to_owned(),
                now_ms: 15_000,
                chain_depth: 0,
                dry_run: false,
            },
            &mut exec,
        )
        .expect("cooldown");
    assert_eq!(cd.status, RunStatus::Skipped);
    assert!(cd.detail.contains("cooldown"));

    // Causal chain limit exceeded -> denied.
    assert!(matches!(
        engine.execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "r1".to_owned(),
                occurrence_key: "o_chain".to_owned(),
                now_ms: 30_000,
                chain_depth: 3,
                dry_run: false,
            },
            &mut exec,
        ),
        Err(AutomationError::ChainLimitExceeded { depth: 3, max: 2 })
    ));

    // Refresh condition observation, then verify queue capacity smaller than action count -> QueueFull.
    conn.execute(
        "UPDATE observations SET observed_ms = 29000 WHERE home_id = 'h1' AND channel_id = 'c2';",
        [],
    )
    .expect("refresh obs");
    let mut tiny = AutomationEngine::new(1);
    conn.execute(
        "INSERT INTO actions VALUES ('h1','r1',1,'c1',?1);",
        [serde_json::to_string(&PropertyValue::Bool(false)).expect("json")],
    )
    .expect("second action");
    assert!(matches!(
        tiny.execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "r1".to_owned(),
                occurrence_key: "o_full".to_owned(),
                now_ms: 30_000,
                chain_depth: 0,
                dry_run: false,
            },
            &mut exec,
        ),
        Err(AutomationError::QueueFull { limit: 1 })
    ));

    // Revoke creator's grant -> execution denied and rule disabled automatically.
    conn.execute(
        "DELETE FROM grants WHERE home_id = 'h1' AND user_id = 'u_guest' AND channel_id = 'c1';",
        [],
    )
    .expect("revoke");
    assert!(matches!(
        engine.execute(
            &conn,
            &ExecutionRequest {
                home_id: h1.clone(),
                automation_id: "r1".to_owned(),
                occurrence_key: "o_revoked".to_owned(),
                now_ms: 30_000,
                chain_depth: 0,
                dry_run: false,
            },
            &mut exec,
        ),
        Err(AutomationError::CreatorUnauthorized { .. })
    ));
    assert!(!get_automation(&conn, &h1, "r1").expect("reload").enabled);
}

#[test]
fn migration_005_meters_validate_units_gaps_and_counter_resets() {
    let conn = setup_db();
    let h1 = HomeId::new("h1").expect("h1");
    let m1 = ChannelId::new("m1").expect("m1");
    let unverified = ChannelId::new("m_unver").expect("m_unver");

    let sample = |sampled_ms, value, unit: &str, is_cumulative| MeterSample {
        sampled_ms,
        value,
        unit: unit.to_owned(),
        is_cumulative,
    };

    // Unverified meter rejected.
    assert!(record_meter_sample(&conn, &h1, &unverified, &sample(0, 1.0, "kWh", true)).is_err());

    // Cumulative samples with a missing 10-min gap and one counter reset:
    // 10.0 -> 12.5 (+2.5) -> gap -> 15.0 (+2.5) -> reset to 1.2 (+1.2) -> 2.0 (+0.8) = 7.0 kWh.
    record_meter_sample(&conn, &h1, &m1, &sample(0, 10.0, "kWh", true)).expect("s0");
    record_meter_sample(&conn, &h1, &m1, &sample(60_000, 12.5, "kWh", true)).expect("s1");
    record_meter_sample(&conn, &h1, &m1, &sample(240_000, 15.0, "kWh", true)).expect("s2");
    record_meter_sample(&conn, &h1, &m1, &sample(300_000, 1.2, "kWh", true)).expect("s3");
    record_meter_sample(&conn, &h1, &m1, &sample(360_000, 2.0, "kWh", true)).expect("s4");

    let rollup = compute_daily_total(&conn, &h1, &m1, "2026-06-21", 0, 86_400_000, 60_000)
        .expect("daily total");
    assert_eq!(rollup.unit, "kWh");
    assert!((rollup.total - 7.0).abs() < 1e-9);
    assert_eq!(rollup.sample_count, 5);
    assert_eq!(rollup.missing_gaps, 2);
    assert_eq!(rollup.counter_resets, 1);

    // Mixed units rejected.
    record_meter_sample(&conn, &h1, &m1, &sample(420_000, 2.5, "Wh", true)).expect("mixed unit");
    assert!(compute_daily_total(&conn, &h1, &m1, "2026-06-21", 0, 86_400_000, 60_000).is_err());
}
