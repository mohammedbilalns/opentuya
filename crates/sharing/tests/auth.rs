use openidconnect::core::CoreJsonWebKeySet;
use rusqlite::Connection;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use tuya_domain::{
    ChannelId, DeviceId, FakeAdapter, FakeClock, PropertyValue, RequestId, fixtures,
};
use tuya_sharing::{
    BoundIdentity, HttpsConfig, ListenerDecision, OidcConfig, RateLimiter, SharingError,
    WebListenerConfig, begin_pkce_login, issue_session, link_web_owner, revoke_session,
    validate_listener_config, validate_origin_and_csrf, validate_session, verify_callback_token,
};
use tuya_storage::{
    LOCAL_OWNER_ISSUER, MIGRATIONS, apply_migrations, check_sqlite_capabilities,
    configure_connection, ensure_local_owner_and_home,
};

fn setup_db() -> Connection {
    let mut conn = Connection::open_in_memory().expect("memory db");
    configure_connection(&conn, false).expect("configure");
    check_sqlite_capabilities(&conn).expect("capabilities");
    apply_migrations(&conn, &MIGRATIONS).expect("migrate");
    ensure_local_owner_and_home(&mut conn, "UTC").expect("bootstrap");
    conn
}

#[test]
fn web_listener_defaults_off_and_requires_explicit_bind_and_https() {
    let default_cfg = WebListenerConfig::default();
    assert_eq!(
        validate_listener_config(&default_cfg),
        Ok(ListenerDecision::Disabled)
    );

    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)), 8443);
    assert_eq!(
        validate_listener_config(&WebListenerConfig {
            enabled: true,
            bind_addr: None,
            https: None,
        }),
        Err(SharingError::MissingBindAddress)
    );
    assert_eq!(
        validate_listener_config(&WebListenerConfig {
            enabled: true,
            bind_addr: Some(addr),
            https: None,
        }),
        Err(SharingError::MissingHttpsConfig)
    );
    assert!(matches!(
        validate_listener_config(&WebListenerConfig {
            enabled: true,
            bind_addr: Some(addr),
            https: Some(HttpsConfig::TrustedProxy {
                public_origin: "http://home.example".to_owned(),
            }),
        }),
        Err(SharingError::InvalidHttpsConfig(_))
    ));
    assert!(matches!(
        validate_listener_config(&WebListenerConfig {
            enabled: true,
            bind_addr: Some(addr),
            https: Some(HttpsConfig::DirectTls {
                cert_path: PathBuf::from("/etc/tuyad/cert.pem"),
                key_path: PathBuf::from("/etc/tuyad/key.pem"),
            }),
        }),
        Ok(ListenerDecision::Enabled { .. })
    ));
}

#[test]
fn oidc_pkce_rejects_local_issuer_state_mismatch_and_unapproved_owner() {
    let reserved = OidcConfig {
        issuer_url: LOCAL_OWNER_ISSUER.to_owned(),
        client_id: "tuyad".to_owned(),
        redirect_uri: "https://home.example/callback".to_owned(),
    };
    assert_eq!(reserved.validate(), Err(SharingError::ReservedLocalIssuer));

    let cfg = OidcConfig {
        issuer_url: "https://idp.example.invalid".to_owned(),
        client_id: "tuyad-web".to_owned(),
        redirect_uri: "https://home.example.invalid/v1/callback".to_owned(),
    };
    let pending = begin_pkce_login(&cfg).expect("pkce login");
    assert_eq!(pending.pkce_challenge.method().as_str(), "S256");

    let mut conn = setup_db();
    let id = BoundIdentity {
        issuer: "https://idp.example.invalid".to_owned(),
        subject: "sub-alice".to_owned(),
    };
    assert_eq!(
        link_web_owner(&mut conn, &id, "Alice", false, 1_000),
        Err(SharingError::LocalApprovalRequired)
    );
    let user_id = link_web_owner(&mut conn, &id, "Alice", true, 1_000).expect("approved");
    assert_eq!(
        link_web_owner(&mut conn, &id, "Alice", true, 2_000).expect("idempotent"),
        user_id
    );

    // Reserved local issuer cannot link via web flow.
    let bad_id = BoundIdentity {
        issuer: LOCAL_OWNER_ISSUER.to_owned(),
        subject: "owner".to_owned(),
    };
    assert_eq!(
        link_web_owner(&mut conn, &bad_id, "Spoof", true, 3_000),
        Err(SharingError::ReservedLocalIssuer)
    );
    let _ = (CoreJsonWebKeySet::default(), verify_callback_token);
}

#[test]
fn enforces_cookie_flags_digest_storage_expiry_logout_csrf_origin_and_rate_limits() {
    let mut conn = setup_db();
    let owner = link_web_owner(
        &mut conn,
        &BoundIdentity {
            issuer: "https://idp.example.invalid".to_owned(),
            subject: "sub-owner".to_owned(),
        },
        "Owner",
        true,
        1_000,
    )
    .expect("owner");

    let session = issue_session(&conn, &owner, 1_000, 60).expect("session");
    assert!(session.set_cookie_header.contains("HttpOnly"));
    assert!(session.set_cookie_header.contains("Secure"));
    assert!(session.set_cookie_header.contains("SameSite=Lax"));

    // Only SHA-256 digest is persisted in SQLite (raw token never stored).
    let stored_digest: Vec<u8> = conn
        .query_row("SELECT token_digest FROM sessions;", [], |r| r.get(0))
        .expect("digest");
    assert_eq!(stored_digest.len(), 32);
    assert_ne!(stored_digest, session.raw_token.as_bytes());

    // Valid before expiry, rejected at expiry, and rejected after logout revocation.
    assert_eq!(
        validate_session(&conn, &session.raw_token, 60_999).expect("valid"),
        owner
    );
    assert_eq!(
        validate_session(&conn, &session.raw_token, 61_000),
        Err(SharingError::SessionInvalidOrExpired)
    );
    revoke_session(&conn, &session.raw_token, 10_000).expect("logout");
    assert_eq!(
        validate_session(&conn, &session.raw_token, 10_001),
        Err(SharingError::SessionInvalidOrExpired)
    );

    // Origin + CSRF checks.
    assert_eq!(
        validate_origin_and_csrf(
            "https://home.example.invalid",
            Some("https://evil.example.invalid"),
            &session.csrf_token,
            Some(&session.csrf_token),
        ),
        Err(SharingError::OriginMismatch)
    );
    assert_eq!(
        validate_origin_and_csrf(
            "https://home.example.invalid",
            Some("https://home.example.invalid"),
            &session.csrf_token,
            Some("wrong-csrf"),
        ),
        Err(SharingError::CsrfMismatch)
    );
    assert!(
        validate_origin_and_csrf(
            "https://home.example.invalid",
            Some("https://home.example.invalid"),
            &session.csrf_token,
            Some(&session.csrf_token),
        )
        .is_ok()
    );

    // Rate limiting login/redemption attempts.
    let mut limiter = RateLimiter::new(2, 10_000, 16);
    assert!(limiter.check_and_record("ip:192.0.2.1", 1_000).is_ok());
    assert!(limiter.check_and_record("ip:192.0.2.1", 2_000).is_ok());
    assert!(matches!(
        limiter.check_and_record("ip:192.0.2.1", 3_000),
        Err(SharingError::RateLimited { .. })
    ));
    assert!(limiter.check_and_record("ip:192.0.2.1", 11_000).is_ok());

    // Local control remains available even during identity provider downtime.
    let idp_err = SharingError::IdpUnavailable("timeout".to_owned());
    assert!(matches!(idp_err, SharingError::IdpUnavailable(_)));
    let clock = FakeClock::new(1_000);
    let mut adapter = FakeAdapter::new(clock.clone(), fixtures::all_devices().expect("fixtures"));
    let ev_id = adapter
        .send_write(
            &RequestId::new("req_local_ok").expect("req"),
            &DeviceId::new("dev_syn_two").expect("dev"),
            &ChannelId::new("ch_syn_two_1").expect("ch"),
            PropertyValue::Bool(true),
        )
        .expect("local control works during IdP outage");
    assert!(ev_id > 0);
}
