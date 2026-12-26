use tuya_domain::{ChannelId, ConnectionState, DeviceId};
use tuya_tray::model::{
    DEFAULT_LAUNCHER_COMMAND, LifecycleEvent, OfflineNotifier, ServiceLifecycle, TrayFavourite,
    TrayHostStatus, TrayState,
};

#[test]
fn detects_missing_tray_host_and_preserves_launcher_path() {
    assert_eq!(
        TrayHostStatus::detect(false, DEFAULT_LAUNCHER_COMMAND),
        TrayHostStatus::Missing {
            fallback_launcher: "tuya-desktop".to_owned()
        }
    );
    assert_eq!(
        TrayHostStatus::detect(true, DEFAULT_LAUNCHER_COMMAND),
        TrayHostStatus::Present
    );
}

#[test]
fn synchronizes_tray_favourites_with_physical_switch_changes() {
    let ch = ChannelId::new("ch_porch").expect("ch");
    let mut tray = TrayState::default();
    tray.set_favourites([TrayFavourite {
        channel_id: ch.clone(),
        label: "Porch Light".to_owned(),
        observed_on: Some(false),
    }]);
    assert!(tray.apply_observation(&ch, true));
    assert_eq!(tray.favourites()[0].observed_on, Some(true));
    assert!(tray.apply_observation(&ch, false));
    assert_eq!(tray.favourites()[0].observed_on, Some(false));
    assert!(!tray.apply_observation(&ChannelId::new("other").expect("other"), true));
}

#[test]
fn deduplicates_offline_notifications_and_redacts_lock_screen_details() {
    let mut notifier = OfflineNotifier::default();
    let dev = DeviceId::new("dev_hall").expect("dev");

    // Lock screen hides private device name.
    let first = notifier
        .on_connection_state(&dev, "Living Hall Module", ConnectionState::Offline, true)
        .expect("first offline notifies");
    assert!(!first.body.contains("Living Hall Module"));

    // Repeated offline report is deduplicated.
    assert!(
        notifier
            .on_connection_state(&dev, "Living Hall Module", ConnectionState::Offline, false)
            .is_none()
    );

    // Recovery resets deduplication; unlocked screen shows friendly name on next outage.
    assert!(
        notifier
            .on_connection_state(&dev, "Living Hall Module", ConnectionState::Online, false)
            .is_none()
    );
    let second = notifier
        .on_connection_state(&dev, "Living Hall Module", ConnectionState::Offline, false)
        .expect("second outage notifies");
    assert!(second.body.contains("Living Hall Module"));
}

#[test]
fn transitions_lifecycle_across_login_logout_suspend_crash_and_locked_keyring() {
    let st = ServiceLifecycle::Stopped.apply(LifecycleEvent::Login);
    assert_eq!(st, ServiceLifecycle::Running);
    let st = st.apply(LifecycleEvent::Suspend);
    assert_eq!(st, ServiceLifecycle::StaleSuspended);
    let st = st.apply(LifecycleEvent::Resume);
    assert_eq!(st, ServiceLifecycle::Running);
    let st = st.apply(LifecycleEvent::CrashRecovered);
    assert_eq!(st, ServiceLifecycle::Running);
    let st = st.apply(LifecycleEvent::KeyringLocked);
    assert_eq!(st, ServiceLifecycle::LockedKeyring);
    // Resume must not clear locked keyring state without unlock.
    assert_eq!(
        st.apply(LifecycleEvent::Resume),
        ServiceLifecycle::LockedKeyring
    );
    let st = st.apply(LifecycleEvent::KeyringUnlocked);
    assert_eq!(st, ServiceLifecycle::Running);
    assert_eq!(st.apply(LifecycleEvent::Logout), ServiceLifecycle::Stopped);
}
