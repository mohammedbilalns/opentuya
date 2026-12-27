use rusqlite::Connection;
use tuya_domain::{HomeId, UserId};
use tuya_storage::command_requests::{self, CommandRequestKey, TargetCompletion};
use tuya_storage::{
    MIGRATIONS, StoredCommand, StoredCommandStatus, apply_migrations, configure_connection,
    get_command, mark_interrupted_pending_unknown,
};

#[test]
fn v6_preserves_legacy_history_and_recovers_only_unfinished_targets_in_each_home() {
    let mut conn = Connection::open_in_memory().expect("open database");
    configure_connection(&conn, false).expect("configure database");
    assert_eq!(
        apply_migrations(&conn, &MIGRATIONS[..5]).expect("schema v5"),
        5
    );
    conn.execute_batch(
        "INSERT INTO users VALUES ('owner','Owner','local','owner');
         INSERT INTO homes (id,name,timezone,owner_id) VALUES
           ('home_a','Home A','UTC','owner'), ('home_b','Home B','UTC','owner');
         INSERT INTO devices (home_id,id,vendor_id,name) VALUES
           ('home_a','device','vendor','Module'), ('home_b','device','vendor','Module');
         INSERT INTO channels (home_id,id,device_id,name,kind) VALUES
           ('home_a','channel','device','Switch','switch'), ('home_b','channel','device','Switch','switch');
         INSERT INTO commands (home_id,actor_id,request_id,channel_id,desired_json,status,created_ms,finished_ms)
         VALUES ('home_a','owner','legacy','channel','true','confirmed',1,2);",
    ).expect("populate schema v5");

    assert_eq!(
        apply_migrations(&conn, &MIGRATIONS).expect("forward migration"),
        6
    );
    let home_a = HomeId::new("home_a").expect("home ID");
    let owner = UserId::new("owner").expect("actor ID");
    let legacy = get_command(&conn, &home_a, &owner, "legacy")
        .expect("query legacy command")
        .expect("legacy command exists");
    assert_eq!(legacy.status, StoredCommandStatus::Confirmed);
    assert_eq!(legacy.finished_ms, Some(2));

    for home_id in ["home_a", "home_b"] {
        let key = CommandRequestKey {
            home_id,
            actor_id: "owner",
            request_id: "same_id",
        };
        let tx = conn.transaction().expect("reserve transaction");
        command_requests::insert_request(&tx, key, r#"{"value":true}"#, 10)
            .expect("reserve request");
        command_requests::insert_target(
            &tx,
            key,
            0,
            &StoredCommand {
                home_id: home_id.to_owned(),
                actor_id: "owner".to_owned(),
                request_id: "same_id".to_owned(),
                channel_id: "channel".to_owned(),
                expected_revision: None,
                desired_json: "true".to_owned(),
                status: StoredCommandStatus::Pending,
                created_ms: 10,
                finished_ms: None,
            },
        )
        .expect("reserve target");
        if home_id == "home_a" {
            command_requests::finish_target(
                &tx,
                key,
                TargetCompletion {
                    channel_id: "channel",
                    command_id: "same_id",
                    status: StoredCommandStatus::Confirmed,
                    audit_outcome: "confirmed",
                    result_json: r#"{"status":"confirmed"}"#,
                },
                11,
            )
            .expect("confirm home A");
            command_requests::finish_request_if_complete(&tx, key, 11).expect("finish home A");
        }
        tx.commit().expect("commit command history");
    }

    let recovered = mark_interrupted_pending_unknown(&mut conn, 12).expect("recover startup state");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].home_id, "home_b");
    for (home_id, status) in [("home_a", "confirmed"), ("home_b", "unknown")] {
        let key = CommandRequestKey {
            home_id,
            actor_id: "owner",
            request_id: "same_id",
        };
        assert!(
            command_requests::get_request(&conn, key)
                .expect("query reservation")
                .expect("reservation exists")
                .complete
        );
        let targets = command_requests::list_targets(&conn, key).expect("load outcome");
        let result: serde_json::Value =
            serde_json::from_str(targets[0].result_json.as_deref().expect("finished target"))
                .expect("valid JSON");
        assert_eq!(result["status"], status);
    }
}
