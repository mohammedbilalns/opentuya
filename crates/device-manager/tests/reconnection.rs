use std::collections::HashMap;
use tuya_device_manager::{
    AddressUpdateOutcome, AuthError, DeviceAuthenticator, DeviceManager, DiscoveryHint,
    ManagerError, ReconnectDecision, ReconnectPolicy,
};
use tuya_domain::{ConnectionState, DeviceId, FakeClock};

#[derive(Default)]
struct FakeAuth {
    outcomes: HashMap<(String, String), Result<(), AuthError>>,
}

impl FakeAuth {
    fn set(&mut self, vendor_id: &str, addr: &str, outcome: Result<(), AuthError>) {
        self.outcomes
            .insert((vendor_id.to_owned(), addr.to_owned()), outcome);
    }
}

impl DeviceAuthenticator for FakeAuth {
    fn authenticate(
        &mut self,
        _device_id: &DeviceId,
        vendor_id: &str,
        candidate_addr: &str,
    ) -> Result<(), AuthError> {
        self.outcomes
            .get(&(vendor_id.to_owned(), candidate_addr.to_owned()))
            .cloned()
            .unwrap_or(Err(AuthError::Unreachable))
    }
}

fn manager_policy() -> ReconnectPolicy {
    ReconnectPolicy {
        max_attempts: 3,
        base_delay_ms: 1_000,
        max_delay_ms: 4_000,
        max_jitter_ms: 250,
    }
}

#[test]
fn enforces_single_owner_and_shared_discovery_across_devices() {
    let mut manager = DeviceManager::new(manager_policy());
    let dev_a = DeviceId::new("dev_a").expect("a");
    let dev_b = DeviceId::new("dev_b").expect("b");
    manager
        .register_module(
            dev_a.clone(),
            "ven_a".to_owned(),
            Some("192.0.2.10".to_owned()),
            ConnectionState::Online,
        )
        .expect("register a");
    manager
        .register_module(
            dev_b,
            "ven_b".to_owned(),
            Some("192.0.2.20".to_owned()),
            ConnectionState::Online,
        )
        .expect("register b");
    assert_eq!(
        manager.register_module(
            dev_a.clone(),
            "ven_a".to_owned(),
            None,
            ConnectionState::Offline,
        ),
        Err(ManagerError::DuplicateOwner(dev_a))
    );

    let clock = FakeClock::new(1_000);
    let mut auth = FakeAuth::default();
    auth.set("ven_a", "192.0.2.10", Ok(()));
    auth.set("ven_b", "192.0.2.20", Ok(()));
    manager.process_discovery_hint(
        DiscoveryHint {
            vendor_id: "ven_a".to_owned(),
            addr: "192.0.2.10".to_owned(),
            protocol: Some("3.5".to_owned()),
            seen_ms: 1_000,
        },
        &clock,
        &mut auth,
    );
    manager.process_discovery_hint(
        DiscoveryHint {
            vendor_id: "ven_b".to_owned(),
            addr: "192.0.2.20".to_owned(),
            protocol: Some("3.5".to_owned()),
            seen_ms: 1_000,
        },
        &clock,
        &mut auth,
    );
    assert_eq!(manager.discovery().len(), 2);
}

#[test]
fn authenticates_ip_change_and_rejects_spoofed_discovery_hint() {
    let mut manager = DeviceManager::new(manager_policy());
    let dev = DeviceId::new("dev_c").expect("c");
    manager
        .register_module(
            dev.clone(),
            "ven_c".to_owned(),
            Some("192.0.2.30".to_owned()),
            ConnectionState::Online,
        )
        .expect("register");

    let clock = FakeClock::new(2_000);
    let mut auth = FakeAuth::default();
    auth.set("ven_c", "192.0.2.99", Err(AuthError::InvalidIdentity));
    let spoofed = manager.process_discovery_hint(
        DiscoveryHint {
            vendor_id: "ven_c".to_owned(),
            addr: "192.0.2.99".to_owned(),
            protocol: Some("3.5".to_owned()),
            seen_ms: 2_000,
        },
        &clock,
        &mut auth,
    );
    assert!(matches!(
        spoofed,
        AddressUpdateOutcome::RejectedKeepStored {
            stored_addr: Some(ref addr),
            reason: AuthError::InvalidIdentity,
            ..
        } if addr == "192.0.2.30"
    ));
    assert_eq!(
        manager.module(&dev).and_then(|m| m.stored_addr.as_deref()),
        Some("192.0.2.30")
    );

    // Legitimate DHCP IP change succeeds once authenticated.
    auth.set("ven_c", "192.0.2.45", Ok(()));
    let updated = manager.process_discovery_hint(
        DiscoveryHint {
            vendor_id: "ven_c".to_owned(),
            addr: "192.0.2.45".to_owned(),
            protocol: Some("3.5".to_owned()),
            seen_ms: 3_000,
        },
        &clock,
        &mut auth,
    );
    assert!(matches!(
        updated,
        AddressUpdateOutcome::UpdatedAuthenticated {
            ref new_addr,
            ..
        } if new_addr == "192.0.2.45"
    ));
    assert_eq!(
        manager.module(&dev).map(|m| m.state),
        Some(ConnectionState::Online)
    );
}

#[test]
fn recovers_from_router_restart_with_bounded_backoff_jitter_and_reset() {
    let policy = manager_policy();
    let mut manager = DeviceManager::new(policy);
    let dev = DeviceId::new("dev_router").expect("id");
    manager
        .register_module(
            dev.clone(),
            "ven_r".to_owned(),
            Some("192.0.2.50".to_owned()),
            ConnectionState::Online,
        )
        .expect("register");

    let clock = FakeClock::new(10_000);
    let mut auth = FakeAuth::default();
    auth.set("ven_r", "192.0.2.50", Err(AuthError::Unreachable));

    let d1 = manager
        .attempt_reconnect(&dev, &clock, &mut auth)
        .expect("attempt 1");
    let ReconnectDecision::RetryAt {
        attempt: 1,
        delay_ms: delay1,
        ..
    } = d1
    else {
        panic!("expected RetryAt 1");
    };
    assert!((1_000..=1_250).contains(&delay1));

    clock.advance_ms(delay1);
    let d2 = manager
        .attempt_reconnect(&dev, &clock, &mut auth)
        .expect("attempt 2");
    let ReconnectDecision::RetryAt {
        attempt: 2,
        delay_ms: delay2,
        ..
    } = d2
    else {
        panic!("expected RetryAt 2");
    };
    assert!((2_000..=2_250).contains(&delay2));

    clock.advance_ms(delay2);
    let d3 = manager
        .attempt_reconnect(&dev, &clock, &mut auth)
        .expect("attempt 3");
    let ReconnectDecision::RetryAt {
        attempt: 3,
        delay_ms: delay3,
        ..
    } = d3
    else {
        panic!("expected RetryAt 3");
    };
    assert!((4_000..=4_250).contains(&delay3));

    // Bounded attempts stop retrying after max_attempts.
    let exhausted = manager
        .attempt_reconnect(&dev, &clock, &mut auth)
        .expect("exhausted");
    assert_eq!(exhausted, ReconnectDecision::Exhausted { attempts: 3 });

    // Router comes back: communication succeeds and backoff resets.
    auth.set("ven_r", "192.0.2.50", Ok(()));
    manager
        .attempt_reconnect(&dev, &clock, &mut auth)
        .expect("recovered");
    assert_eq!(
        manager
            .module(&dev)
            .map(|m| (m.state, m.tracker.attempts())),
        Some((ConnectionState::Online, 0))
    );
}

#[test]
fn handles_suspend_resume_and_locked_state() {
    let mut manager = DeviceManager::new(manager_policy());
    let dev = DeviceId::new("dev_lap").expect("id");
    let locked_dev = DeviceId::new("dev_lock").expect("id");
    manager
        .register_module(
            dev.clone(),
            "ven_lap".to_owned(),
            Some("192.0.2.60".to_owned()),
            ConnectionState::Online,
        )
        .expect("register lap");
    manager
        .register_module(
            locked_dev.clone(),
            "ven_lock".to_owned(),
            Some("192.0.2.61".to_owned()),
            ConnectionState::Online,
        )
        .expect("register lock");

    manager.handle_suspend();
    assert_eq!(
        manager.module(&dev).map(|m| m.state),
        Some(ConnectionState::Stale)
    );
    assert_eq!(
        manager.module(&locked_dev).map(|m| m.state),
        Some(ConnectionState::Stale)
    );

    let clock = FakeClock::new(50_000);
    let mut auth = FakeAuth::default();
    auth.set("ven_lap", "192.0.2.60", Ok(()));
    auth.set("ven_lock", "192.0.2.61", Err(AuthError::Locked));

    manager.handle_resume(&clock, &mut auth);
    assert_eq!(
        manager.module(&dev).map(|m| m.state),
        Some(ConnectionState::Online)
    );
    assert_eq!(
        manager.module(&locked_dev).map(|m| m.state),
        Some(ConnectionState::Locked)
    );
}
