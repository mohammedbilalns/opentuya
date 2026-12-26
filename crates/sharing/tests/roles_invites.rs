use rusqlite::Connection;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tuya_domain::{ChannelId, HomeId, UserId};
use tuya_sharing::{
    ChannelGrantSelection, GrantAccess, HomeAction, HomeRole, InviteRole, SharingError, authorize,
    create_invitation, lookup_home_role, redeem_invitation, revoke_member, sanitize_invite_url,
    snapshot_room_grants, transfer_ownership,
};
use tuya_storage::{
    MIGRATIONS, apply_migrations, check_sqlite_capabilities, configure_connection,
    ensure_private_dir,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDb {
    dir: PathBuf,
    path: PathBuf,
}

impl TempDb {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "opentuya_sharing_test_{label}_{}_{nanos}_{seq}",
            std::process::id()
        ));
        ensure_private_dir(&dir).expect("temp dir");
        let path = dir.join("tuyad.db");
        let conn = Connection::open(&path).expect("open db");
        configure_connection(&conn, true).expect("configure");
        check_sqlite_capabilities(&conn).expect("capabilities");
        apply_migrations(&conn, &MIGRATIONS).expect("migrate");
        conn.execute_batch(
            "INSERT INTO users VALUES ('u_owner','Owner','local://tuyad','owner');
             INSERT INTO users VALUES ('u_admin','Admin','idp','admin');
             INSERT INTO users VALUES ('u_member','Member','idp','member');
             INSERT INTO users VALUES ('u_guest1','Guest1','idp','guest1');
             INSERT INTO users VALUES ('u_guest2','Guest2','idp','guest2');
             INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h1','H1','UTC','u_owner');
             INSERT INTO members VALUES ('h1','u_admin','admin',NULL);
             INSERT INTO rooms VALUES ('h1','r_hall','Hall');
             INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h1','d1','v1','Dev1');
             INSERT INTO channels (home_id,id,device_id,room_id,name,kind,lan_dp,lan_verified) VALUES
               ('h1','c1','d1','r_hall','Light 1','switch',1,1),
               ('h1','c2','d1','r_hall','Light 2','switch',2,1),
               ('h1','c3','d1',NULL,'Private','switch',3,1);",
        )
        .expect("seed");
        Self { dir, path }
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn permission_matrix_matches_contract_for_every_role() {
    assert!(authorize(
        Some(HomeRole::Owner),
        HomeAction::ImportDeviceCredentials {
            is_local_owner: true
        }
    ));
    assert!(!authorize(
        Some(HomeRole::Owner),
        HomeAction::ImportDeviceCredentials {
            is_local_owner: false
        }
    ));
    assert!(!authorize(Some(HomeRole::Admin), HomeAction::ManageAdmins));
    assert!(authorize(Some(HomeRole::Owner), HomeAction::ManageAdmins));
    assert!(!authorize(
        Some(HomeRole::Admin),
        HomeAction::TransferOwnership
    ));
    assert!(authorize(
        Some(HomeRole::Admin),
        HomeAction::ManageMembersAndGuests
    ));
    assert!(!authorize(
        Some(HomeRole::Member),
        HomeAction::EditRoomsAndGroups
    ));
    assert!(authorize(
        Some(HomeRole::Member),
        HomeAction::ControlChannel {
            grant: None,
            read_only: false
        }
    ));
    // Read-only properties stay read-only even for owners.
    assert!(!authorize(
        Some(HomeRole::Owner),
        HomeAction::ControlChannel {
            grant: Some(GrantAccess::Control),
            read_only: true
        }
    ));
    assert!(authorize(
        Some(HomeRole::Guest),
        HomeAction::ViewChannel {
            grant: Some(GrantAccess::View)
        }
    ));
    assert!(!authorize(
        Some(HomeRole::Guest),
        HomeAction::ControlChannel {
            grant: Some(GrantAccess::View),
            read_only: false
        }
    ));
    assert!(authorize(
        Some(HomeRole::Guest),
        HomeAction::ControlChannel {
            grant: Some(GrantAccess::Control),
            read_only: false
        }
    ));
    assert!(!authorize(
        None,
        HomeAction::ViewChannel {
            grant: Some(GrantAccess::Control)
        }
    ));
}

#[test]
fn snapshots_rooms_strips_fragments_races_redemption_and_keeps_new_devices_private() {
    let db = TempDb::new("race");
    let mut conn = Connection::open(&db.path).expect("open");
    configure_connection(&conn, true).expect("configure");
    let h1 = HomeId::new("h1").expect("h1");
    let owner = UserId::new("u_owner").expect("owner");
    let admin = UserId::new("u_admin").expect("admin");
    let g1 = UserId::new("u_guest1").expect("g1");
    let g2 = UserId::new("u_guest2").expect("g2");

    // Admin cannot issue an Admin invite.
    assert_eq!(
        create_invitation(
            &mut conn,
            &h1,
            &admin,
            InviteRole::Admin,
            &[],
            "https://home.example.invalid/accept",
            10_000,
            1_000,
            true,
        )
        .err(),
        Some(SharingError::Forbidden)
    );

    // Snapshot room grants explicitly; requires preview confirmation.
    let room_grants =
        snapshot_room_grants(&conn, &h1, &["r_hall"], GrantAccess::Control).expect("snap");
    assert_eq!(room_grants.len(), 2);
    assert_eq!(
        create_invitation(
            &mut conn,
            &h1,
            &admin,
            InviteRole::Guest,
            &room_grants,
            "https://home.example.invalid/accept",
            10_000,
            1_000,
            false,
        )
        .err(),
        Some(SharingError::PreviewConfirmationRequired)
    );

    let invite = create_invitation(
        &mut conn,
        &h1,
        &admin,
        InviteRole::Guest,
        &room_grants,
        "https://home.example.invalid/accept",
        10_000,
        1_000,
        true,
    )
    .expect("issue");
    assert!(invite.fragment_url.contains("#invite="));
    assert_eq!(
        sanitize_invite_url(&invite.fragment_url),
        "https://home.example.invalid/accept"
    );
    // Raw invite secret must not appear in SQLite bytes.
    let raw_db = fs::read(&db.path).expect("read db");
    assert!(!String::from_utf8_lossy(&raw_db).contains(&invite.secret_token));

    // Unauthenticated redemption rejected.
    assert_eq!(
        redeem_invitation(&mut conn, None, &invite.secret_token, 2_000),
        Err(SharingError::AuthenticationRequired)
    );

    // Race two authenticated redemptions concurrently; exactly one succeeds.
    let p1 = db.path.clone();
    let p2 = db.path.clone();
    let tok1 = invite.secret_token.clone();
    let tok2 = invite.secret_token.clone();
    let t1 = std::thread::spawn(move || {
        let mut c = Connection::open(p1).expect("c1");
        configure_connection(&c, true).expect("cfg1");
        redeem_invitation(&mut c, Some(&g1), &tok1, 2_000)
    });
    let t2 = std::thread::spawn(move || {
        let mut c = Connection::open(p2).expect("c2");
        configure_connection(&c, true).expect("cfg2");
        redeem_invitation(&mut c, Some(&g2), &tok2, 2_000)
    });
    let r1 = t1.join().expect("join1");
    let r2 = t2.join().expect("join2");
    assert_eq!(
        [r1.is_ok(), r2.is_ok()]
            .into_iter()
            .filter(|ok| *ok)
            .count(),
        1
    );
    let winner = r1.or(r2).expect("one winner");
    assert_eq!(winner.grants_copied, 2);

    // Adding a new channel in r_hall later keeps it private from the redeemed guest.
    conn.execute(
        "INSERT INTO channels (home_id,id,device_id,room_id,name,kind,lan_dp,lan_verified)
         VALUES ('h1','c_new','d1','r_hall','New Light','switch',4,1);",
        [],
    )
    .expect("new channel");
    let guest_visible = tuya_storage::list_authorized_channels(&conn, &h1, &winner.user_id, 2_500)
        .expect("visible");
    assert_eq!(guest_visible.len(), 2);
    assert!(guest_visible.iter().all(|c| c.id.as_str() != "c_new"));

    // Expired and revoked-issuer invites rejected.
    let expiring = create_invitation(
        &mut conn,
        &h1,
        &owner,
        InviteRole::Member,
        &[],
        "https://home.example.invalid/accept",
        3_000,
        2_000,
        true,
    )
    .expect("expiring");
    assert_eq!(
        redeem_invitation(
            &mut conn,
            Some(&UserId::new("u_member").expect("m")),
            &expiring.secret_token,
            3_000
        ),
        Err(SharingError::InvitationInvalidOrExpired)
    );
}

#[test]
fn revokes_member_cascades_invites_commands_and_transfers_ownership_atomically() {
    let db = TempDb::new("revoke");
    let mut conn = Connection::open(&db.path).expect("open");
    configure_connection(&conn, true).expect("configure");
    let h1 = HomeId::new("h1").expect("h1");
    let owner = UserId::new("u_owner").expect("owner");
    let admin = UserId::new("u_admin").expect("admin");
    let member = UserId::new("u_member").expect("member");

    let admin_invite = create_invitation(
        &mut conn,
        &h1,
        &admin,
        InviteRole::Guest,
        &[ChannelGrantSelection {
            channel_id: ChannelId::new("c1").expect("c1"),
            access: GrantAccess::View,
        }],
        "https://home.example.invalid/accept",
        10_000,
        1_000,
        true,
    )
    .expect("admin invite");

    // Seed an undispatched pending command for admin.
    conn.execute(
        "INSERT INTO commands (home_id,actor_id,request_id,channel_id,desired_json,status,created_ms)
         VALUES ('h1','u_admin','req_pending','c1','true','pending',1000);",
        [],
    )
    .expect("seed pending");

    // Revoking admin invalidates their invite and cancels undispatched commands.
    let effect = revoke_member(&mut conn, &h1, &owner, &admin, 2_000).expect("revoke");
    assert!(effect.close_streams);
    assert_eq!(effect.invalidated_invitations, 1);
    assert_eq!(effect.cancelled_commands, 1);
    assert_eq!(
        redeem_invitation(&mut conn, Some(&member), &admin_invite.secret_token, 2_100),
        Err(SharingError::InvitationInvalidOrExpired)
    );

    // Ownership transfer keeps exactly one owner outside members; rollback preserves original.
    conn.execute(
        "INSERT INTO members VALUES ('h1','u_member','member',NULL);",
        [],
    )
    .expect("add member");
    conn.execute_batch(
        "CREATE TRIGGER fail_transfer BEFORE UPDATE OF owner_id ON homes
         BEGIN SELECT RAISE(ABORT, 'simulated transfer failure'); END;",
    )
    .expect("trigger");
    assert!(
        transfer_ownership(
            &mut conn,
            &h1,
            &owner,
            &member,
            Some(InviteRole::Admin),
            3_000
        )
        .is_err()
    );
    assert_eq!(
        lookup_home_role(&conn, &h1, &owner, 3_000).expect("owner intact"),
        Some(HomeRole::Owner)
    );
    conn.execute_batch("DROP TRIGGER fail_transfer;")
        .expect("drop trigger");

    transfer_ownership(
        &mut conn,
        &h1,
        &owner,
        &member,
        Some(InviteRole::Admin),
        3_100,
    )
    .expect("transfer ok");
    assert_eq!(
        lookup_home_role(&conn, &h1, &member, 3_100).expect("new owner"),
        Some(HomeRole::Owner)
    );
    assert_eq!(
        lookup_home_role(&conn, &h1, &owner, 3_100).expect("former owner role"),
        Some(HomeRole::Admin)
    );
    let new_owner_member_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM members WHERE home_id = 'h1' AND user_id = 'u_member';",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(new_owner_member_rows, 0);
}
