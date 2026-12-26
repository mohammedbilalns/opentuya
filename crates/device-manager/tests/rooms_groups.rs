use rusqlite::Connection;
use std::collections::HashSet;
use tuya_device_manager::{
    BulkChannelStatus, BulkError, BulkExecutor, build_reviewed_retry, execute_bulk_command,
    suggest_safe_group_targets,
};
use tuya_domain::{
    Channel, ChannelId, ChannelKind, DisplayName, HomeId, PropertyValue, RequestId, UserId,
};
use tuya_storage::{
    MIGRATIONS, apply_migrations, assign_channel_room_and_label, check_sqlite_capabilities,
    configure_connection, create_group, create_room, list_group_channels, remove_room, rename_room,
    suggest_group_channels,
};

struct FixtureExecutor {
    allowed: HashSet<ChannelId>,
    offline: HashSet<ChannelId>,
    uncertain: HashSet<ChannelId>,
    dispatched: Vec<(RequestId, ChannelId)>,
}

impl BulkExecutor for FixtureExecutor {
    fn may_control(&self, _home_id: &HomeId, _actor_id: &UserId, channel_id: &ChannelId) -> bool {
        self.allowed.contains(channel_id)
    }

    fn execute_channel(
        &mut self,
        request_id: &RequestId,
        channel_id: &ChannelId,
        _value: &PropertyValue,
    ) -> (BulkChannelStatus, String) {
        self.dispatched
            .push((request_id.clone(), channel_id.clone()));
        if self.offline.contains(channel_id) {
            return (BulkChannelStatus::Unavailable, "module offline".to_owned());
        }
        if self.uncertain.contains(channel_id) {
            return (
                BulkChannelStatus::Unknown,
                "confirmation timed out".to_owned(),
            );
        }
        (
            BulkChannelStatus::Confirmed,
            "fresh report matched".to_owned(),
        )
    }
}

fn setup_db() -> (Connection, HomeId) {
    let conn = Connection::open_in_memory().expect("open db");
    configure_connection(&conn, false).expect("configure");
    check_sqlite_capabilities(&conn).expect("capabilities");
    apply_migrations(&conn, &MIGRATIONS).expect("migrate");
    conn.execute_batch(
        "INSERT INTO users VALUES ('u_owner','Owner','local://tuyad','owner');
         INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h1','H1','UTC','u_owner');
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','mod_a','v_a','Module A');
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','mod_b','v_b','Module B');
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','mod_c','v_c','Module C');",
    )
    .expect("seed");
    (conn, HomeId::new("h1").expect("h1"))
}

#[test]
fn manages_rooms_independent_channel_labels_groups_and_suggestions() {
    let (mut conn, h1) = setup_db();
    // Seed 8 switches on A (+ timer DP 7 & master DP 13), 8 on B, 2 on C.
    for i in 1..=8 {
        conn.execute(
            "INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified)
             VALUES ('h1',?1,'mod_a',?2,'switch',?3,1);",
            rusqlite::params![format!("ch_a_{i}"), format!("A Light {i}"), i],
        )
        .expect("a ch");
        conn.execute(
            "INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified)
             VALUES ('h1',?1,'mod_b',?2,'switch',?3,1);",
            rusqlite::params![format!("ch_b_{i}"), format!("B Load {i}"), i],
        )
        .expect("b ch");
    }
    for i in 1..=2 {
        conn.execute(
            "INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified)
             VALUES ('h1',?1,'mod_c',?2,'switch',?3,1);",
            rusqlite::params![format!("ch_c_{i}"), format!("C Light {i}"), i],
        )
        .expect("c ch");
    }
    conn.execute_batch(
        "INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified) VALUES
           ('h1','ch_a_timer','mod_a','Timer 7','unknown',9,0),
           ('h1','ch_a_master','mod_a','Master','master_switch',13,0);",
    )
    .expect("seed non-switch");

    create_room(
        &conn,
        &h1,
        "r_hall",
        &DisplayName::new("Hall").expect("name"),
    )
    .expect("room 1");
    create_room(
        &conn,
        &h1,
        "r_porch",
        &DisplayName::new("Porch").expect("name"),
    )
    .expect("room 2");
    rename_room(
        &conn,
        &h1,
        "r_hall",
        &DisplayName::new("Living Hall").expect("name"),
    )
    .expect("rename");

    // Two channels from the same module placed in different rooms with independent labels.
    let c_a1 = ChannelId::new("ch_a_1").expect("a1");
    let c_a2 = ChannelId::new("ch_a_2").expect("a2");
    assign_channel_room_and_label(
        &conn,
        &h1,
        &c_a1,
        Some("r_hall"),
        &DisplayName::new("Sofa Downlight").expect("label"),
    )
    .expect("assign a1");
    assign_channel_room_and_label(
        &conn,
        &h1,
        &c_a2,
        Some("r_porch"),
        &DisplayName::new("Entry Porch").expect("label"),
    )
    .expect("assign a2");

    // Removing a room keeps physical devices and channels intact (room_id becomes NULL).
    remove_room(&mut conn, &h1, "r_porch").expect("remove room");
    let (room_after, label_after): (Option<String>, String) = conn
        .query_row(
            "SELECT room_id, name FROM channels WHERE home_id = 'h1' AND id = 'ch_a_2';",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("check channel");
    assert_eq!(room_after, None);
    assert_eq!(label_after, "Entry Porch");

    // Explicit test, lights, and fans groups; duplicate members removed once.
    create_group(
        &mut conn,
        &h1,
        "test-safe",
        &DisplayName::new("Safe Test").expect("name"),
        &[c_a1.clone(), c_a1.clone()],
    )
    .expect("test group");
    assert_eq!(
        list_group_channels(&conn, &h1, "test-safe").expect("list"),
        vec![c_a1.clone()]
    );
    create_group(
        &mut conn,
        &h1,
        "lights",
        &DisplayName::new("Selected Lights").expect("name"),
        &[c_a1.clone(), c_a2],
    )
    .expect("lights");
    create_group(
        &mut conn,
        &h1,
        "fans",
        &DisplayName::new("Selected Fans").expect("name"),
        &[ChannelId::new("ch_b_1").expect("b1")],
    )
    .expect("fans");

    // Automatic group suggestions exclude master controls and unknown properties.
    let suggested = suggest_group_channels(&conn, &h1).expect("suggest");
    assert_eq!(suggested.len(), 18);
    assert!(
        suggested
            .iter()
            .all(|id| id.as_str() != "ch_a_timer" && id.as_str() != "ch_a_master")
    );

    let domain_channels = vec![
        Channel::new(
            c_a1.clone(),
            DisplayName::new("L1").expect("l1"),
            ChannelKind::Switch,
            Some(1),
            true,
            None,
        )
        .expect("ch"),
        Channel::new(
            ChannelId::new("ch_m").expect("m"),
            DisplayName::new("M").expect("m"),
            ChannelKind::MasterSwitch,
            Some(13),
            false,
            None,
        )
        .expect("m"),
        Channel::new(
            ChannelId::new("ch_u").expect("u"),
            DisplayName::new("U").expect("u"),
            ChannelKind::Unknown,
            Some(7),
            false,
            None,
        )
        .expect("u"),
    ];
    assert_eq!(suggest_safe_group_targets(&domain_channels), vec![c_a1]);
}

#[test]
fn rejects_restricted_group_before_any_write_and_handles_18_channel_partial_failure() {
    let h1 = HomeId::new("h1").expect("h1");
    let actor = UserId::new("u_guest").expect("guest");
    let mut targets = Vec::new();
    let mut allowed = HashSet::new();
    let mut offline = HashSet::new();

    for i in 1..=8 {
        let a = ChannelId::new(format!("ch_a_{i}")).expect("a");
        let b = ChannelId::new(format!("ch_b_{i}")).expect("b");
        allowed.insert(a.clone());
        allowed.insert(b.clone());
        offline.insert(b.clone());
        targets.push(a);
        targets.push(b);
    }
    for i in 1..=2 {
        let c = ChannelId::new(format!("ch_c_{i}")).expect("c");
        allowed.insert(c.clone());
        targets.push(c);
    }
    // Inject a duplicate to prove membership is deduplicated before dispatch.
    targets.push(targets[0].clone());

    let restricted = ChannelId::new("ch_restricted").expect("restricted");
    let mut targets_with_restricted = targets.clone();
    targets_with_restricted.push(restricted.clone());

    let mut exec = FixtureExecutor {
        allowed,
        offline,
        uncertain: HashSet::new(),
        dispatched: Vec::new(),
    };
    let rejected = execute_bulk_command(
        &h1,
        &actor,
        RequestId::new("grp_deny").expect("req"),
        &targets_with_restricted,
        &PropertyValue::Bool(false),
        &mut exec,
    );
    assert_eq!(
        rejected,
        Err(BulkError::ForbiddenChannel {
            channel_id: restricted
        })
    );
    assert!(
        exec.dispatched.is_empty(),
        "zero writes may occur before full authorization"
    );

    // 18-channel group with 8-node module B offline -> 10 confirmed, 8 unavailable.
    let report = execute_bulk_command(
        &h1,
        &actor,
        RequestId::new("grp_18").expect("req"),
        &targets,
        &PropertyValue::Bool(false),
        &mut exec,
    )
    .expect("18-ch report");
    assert_eq!(exec.dispatched.len(), 18, "duplicates must be removed");
    assert_eq!(report.confirmed.len(), 10);
    assert_eq!(report.unavailable.len(), 8);
    assert!(report.failed.is_empty());
    assert!(report.unknown.is_empty());

    let summary = report.format_summary();
    assert!(summary.contains("confirmed=10 unavailable=8 failed=0 unknown=0"));

    // Retry only explicitly reviewed failed/unavailable channels with fresh request IDs.
    let reviewed = [
        ChannelId::new("ch_a_1").expect("already confirmed"),
        ChannelId::new("ch_b_1").expect("offline 1"),
        ChannelId::new("ch_b_2").expect("offline 2"),
    ];
    let retry_plan = build_reviewed_retry(
        &report,
        &reviewed,
        &RequestId::new("grp_retry_1").expect("fresh group req"),
    )
    .expect("retry plan");
    assert_eq!(retry_plan.len(), 2);
    assert_eq!(retry_plan[0].1, ChannelId::new("ch_b_1").expect("b1"));
    assert_eq!(retry_plan[1].1, ChannelId::new("ch_b_2").expect("b2"));
    assert!(
        retry_plan
            .iter()
            .all(|(id, _)| id.as_str().starts_with("grp_retry_1_"))
    );
}
