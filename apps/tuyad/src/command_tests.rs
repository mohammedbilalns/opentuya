use crate::backend::RealDaemon;
use crate::backend_tests::HOME_ID;
use std::time::Duration;
use tuya_ipc::AsyncIpcHandler;

#[path = "command_test_fixture.rs"]
mod fixture;
use fixture::{Fixture, channel_req, group_req};

#[tokio::test]
async fn reserves_before_dispatch_and_replays_exact_group_outcome_after_restart() {
    let (fixture, daemon) = Fixture::new(true).await;
    let req = group_req("batch");
    let original = fixture.start_write(&daemon, req.clone()).await;
    // A second daemon must not recover requests still executing in the first.
    assert!(fixture.try_open().is_err());
    let pending = daemon
        .with_core(|core| {
            core.conn.query_row(
        "SELECT count(*) FROM commands WHERE group_request_id = 'batch' AND status = 'pending';",
        [],
        |row| row.get::<_, i64>(0),
    ).expect("query pending commands")
        })
        .await
        .expect("database available");
    assert_eq!(pending, 2);
    assert_eq!(daemon.handle(&req).await["code"], "busy");
    assert_eq!(
        daemon.handle(&channel_req("batch")).await["code"],
        "invalid_value"
    );

    fixture.release_first();
    let confirmed = original.await.expect("group write task");
    assert_eq!(
        confirmed["data"]["confirmed"].as_array().map(Vec::len),
        Some(2)
    );
    let third_revision = daemon
        .with_core(|core| {
            core.conn
                .query_row(
                    "SELECT revision FROM observations WHERE channel_id = 'ch_other';",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .expect("unrequested DP persisted")
        })
        .await
        .expect("database available");
    assert_eq!(third_revision, 1);

    daemon
        .with_core(|core| {
            core.conn.execute(
        "DELETE FROM group_channels WHERE group_id = 'grp_test' AND channel_id = 'ch_b';", [],
    ).expect("change group after dispatch")
        })
        .await
        .expect("database available");
    drop(daemon);
    let daemon = fixture.open();
    assert_eq!(daemon.handle(&req).await, confirmed);
    assert_eq!(fixture.sent_count(), 1);
    assert_eq!(fixture.key_reads(), 1);
}

#[tokio::test]
async fn audit_failure_rolls_back_all_device_results_and_recovery_does_not_replay() {
    let (fixture, daemon) = Fixture::new(false).await;
    daemon
        .with_core(|core| {
            core.conn
                .execute_batch(
                    "CREATE TRIGGER fail_second_audit BEFORE INSERT ON audit_events
         WHEN new.action = 'channel.set' AND new.target_id = 'ch_b'
         BEGIN SELECT RAISE(ABORT, 'fixture audit failure'); END;",
                )
                .expect("inject failure")
        })
        .await
        .expect("database available");
    let req = group_req("interrupted");
    assert_eq!(daemon.handle(&req).await["code"], "internal_error");
    let counts = daemon
        .with_core(|core| {
            core.conn
                .query_row(
                    "SELECT count(*) FILTER (WHERE status = 'pending'),
                (SELECT count(*) FROM observations),
                (SELECT count(*) FROM audit_events WHERE action = 'channel.set')
         FROM commands WHERE group_request_id = 'interrupted';",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    },
                )
                .expect("count persisted rows")
        })
        .await
        .expect("database available");
    assert_eq!(counts, (2, 0, 0));

    drop(daemon);
    let daemon = fixture.open();
    let recovered = daemon.handle(&req).await;
    assert_eq!(
        recovered["data"]["unknown"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(daemon.handle(&req).await, recovered);
    assert_eq!(fixture.sent_count(), 1);
    assert_eq!(fixture.key_reads(), 1);
}

#[tokio::test]
async fn queued_command_rechecks_revision_after_prior_device_commit() {
    let (fixture, daemon) = Fixture::new(true).await;
    let original = fixture.start_write(&daemon, channel_req("first")).await;
    let mut queued_req = channel_req("queued");
    queued_req.expected_revision = Some(0);
    let queued_daemon = daemon.clone();
    let retry = queued_req.clone();
    let queued = tokio::spawn(async move { queued_daemon.handle(&queued_req).await });
    wait_pending(&daemon, "queued").await;
    fixture.release_first();
    let confirmed = original.await.expect("first write");
    assert_eq!(confirmed["status"], "confirmed");
    assert_eq!(daemon.handle(&channel_req("first")).await, confirmed);
    let conflict = queued.await.expect("queued write");
    assert_eq!(conflict["code"], "revision_conflict");
    assert_eq!(daemon.handle(&retry).await, conflict);
    assert_eq!(fixture.sent_count(), 1);
}

#[tokio::test]
async fn rechecks_whole_group_control_permission_before_device_dispatch() {
    let (fixture, daemon) = Fixture::new(false).await;
    daemon
        .with_core(|core| {
            core.conn.execute_batch(
            "INSERT INTO users VALUES ('other_owner','Second household owner','fixture','owner');
             UPDATE homes SET owner_id = 'other_owner' WHERE id = 'h_local_default';",
        ).expect("assign household owner");
            core.conn
                .execute(
                    "INSERT INTO members VALUES ('h_local_default',?1,'guest',NULL);",
                    [&core.owner_id],
                )
                .expect("assign a guest role to the local actor");
            core.conn
                .execute(
                    "INSERT INTO grants VALUES
             ('h_local_default',?1,'ch_a','control'), ('h_local_default',?1,'ch_b','view');",
                    [&core.owner_id],
                )
                .expect("limit guest control");
        })
        .await
        .expect("database available");
    assert_eq!(
        daemon.handle(&group_req("forbidden_group")).await["code"],
        "forbidden"
    );
    assert_eq!(fixture.key_reads(), 0);

    daemon.with_core(|core| core.conn.execute_batch(
        "INSERT INTO devices (home_id,id,vendor_id,name,protocol,host_hint,key_ref)
         VALUES ('h_local_default','dev_second','11234567890123456789ab','Second module','3.3','127.0.0.1','keyring:test');
         UPDATE channels SET device_id = 'dev_second' WHERE id = 'ch_b';"
    ).expect("split group across two devices")).await.expect("database available");
    let second = daemon
        .device_lane(HOME_ID, "dev_second")
        .await
        .expect("second device lane");
    let permit = daemon
        .device_lane(HOME_ID, "dev_test")
        .await
        .expect("device lane available");
    daemon
        .with_core(|core| {
            core.conn
                .execute(
                    "UPDATE grants SET access = 'control' WHERE channel_id = 'ch_b';",
                    [],
                )
                .expect("authorize all targets")
        })
        .await
        .expect("database available");
    let queued_daemon = daemon.clone();
    let queued =
        tokio::spawn(async move { queued_daemon.handle(&group_req("revoked_group")).await });
    wait_pending(&daemon, "revoked_group").await;
    daemon
        .with_core(|core| {
            core.conn
                .execute(
                    "UPDATE grants SET access = 'view' WHERE channel_id = 'ch_b';",
                    [],
                )
                .expect("revoke one target while queued")
        })
        .await
        .expect("database available");
    drop(permit);
    drop(second);

    assert_eq!(
        queued.await.expect("queued group result")["code"],
        "forbidden"
    );
    assert_eq!(fixture.sent_count(), 0);
}

#[tokio::test]
async fn commits_fast_device_before_another_group_device_finishes() {
    let (fixture, daemon) = Fixture::new(true).await;
    daemon.with_core(|core| core.conn.execute_batch(
        "INSERT INTO devices (home_id,id,vendor_id,name,protocol,host_hint,key_ref)
         VALUES ('h_local_default','dev_second','11234567890123456789ab','Second module','3.3','127.0.0.1','keyring:test');
         INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified)
         VALUES ('h_local_default','ch_second','dev_second','Second module switch','switch',1,1);
         INSERT INTO group_channels (home_id,group_id,channel_id)
         VALUES ('h_local_default','grp_test','ch_second');",
    ).expect("add independent device")).await.expect("database available");

    let group = fixture
        .start_write(&daemon, group_req("parallel_group"))
        .await;
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let (confirmed, pending) = daemon
                .with_core(|core| {
                    core.conn
                        .query_row(
                            "SELECT count(*) FILTER (WHERE status = 'confirmed'),
                        count(*) FILTER (WHERE status = 'pending')
                 FROM commands WHERE group_request_id = 'parallel_group';",
                            [],
                            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                        )
                        .expect("query committed group results")
                })
                .await
                .expect("database available");
            if confirmed > 0 {
                assert!(pending > 0);
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("fast device commits while the other write waits");
    fixture.release_first();
    assert_eq!(
        group.await.expect("group result")["data"]["confirmed"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    assert_eq!(fixture.key_reads(), 2);
}

async fn wait_pending(daemon: &RealDaemon, request_id: &'static str) {
    tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            let pending = daemon.with_core(move |core| core.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM command_requests WHERE request_id = ?1 AND finished_ms IS NULL);",
                [request_id], |row| row.get::<_, bool>(0),
            ).expect("query queued request")).await.expect("database available");
            if pending {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("request was durably queued");
}
