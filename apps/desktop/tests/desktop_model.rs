use tuya_desktop::model::{
    ActiveSection, ChannelRowView, DesktopSession, LayoutMode, MaskedDeviceDiagnostics,
    ScreenState, ThemeChoice, WindowState,
};
use tuya_domain::{ChannelId, fixtures};

#[test]
fn screen_states_themes_narrow_layout_and_keyboard_focus_order() {
    for state in [
        ScreenState::Ready,
        ScreenState::Empty,
        ScreenState::Loading,
        ScreenState::Locked,
        ScreenState::Offline,
        ScreenState::PermissionDenied,
        ScreenState::PartialSupport,
    ] {
        assert!(!state.title().is_empty());
        assert!(!state.detail().is_empty());
    }

    assert_eq!(LayoutMode::from_width(480), LayoutMode::NarrowCollapsed);
    assert_eq!(LayoutMode::from_width(600), LayoutMode::NarrowCollapsed);
    assert_eq!(LayoutMode::from_width(920), LayoutMode::Wide);

    let mut win = WindowState::from_synthetic_fixtures().expect("fixtures");
    assert_eq!(win.screen_state, ScreenState::PartialSupport);
    win.theme = ThemeChoice::Dark;
    win.high_contrast = true;
    win.section = ActiveSection::Inspector;
    let focus = win.focus_order();
    assert!(focus.starts_with(&["header.home_selector".to_owned()]));
    assert!(!focus.contains(&"header.theme_toggle".to_owned()));
    assert!(focus.iter().any(|s| s.starts_with("channel.")));
}

#[test]
fn displays_desired_vs_confirmed_stale_timestamp_and_masked_diagnostics() {
    let row = ChannelRowView {
        channel_id: ChannelId::new("ch_1").expect("id"),
        room_label: "Porch".to_owned(),
        display_label: "Entry Light".to_owned(),
        confirmed_state: Some(false),
        pending_desired: Some(true),
        stale: true,
        last_observed_label: Some("2026-12-26T12:00Z".to_owned()),
        favourite: true,
    };
    let caption = row.state_caption();
    assert!(caption.contains("Confirmed: Off"));
    assert!(caption.contains("Desired: On (pending)"));
    assert!(caption.contains("Last seen: 2026-12-26T12:00Z"));

    let dev = fixtures::eight_channel_device().expect("device");
    let diag = MaskedDeviceDiagnostics::from_device(&dev);
    assert!(!diag.masked_vendor_id.contains(dev.vendor_id()));
    assert_eq!(diag.verified_switches, 8);
}

#[test]
fn filters_favourites_on_permission_change_and_closing_window_keeps_daemon_running() {
    let mut win = WindowState::from_synthetic_fixtures().expect("fixtures");
    assert!(win.channels.iter().any(|c| c.favourite));
    // Revoking permission removes channel from favourites immediately.
    win.filter_favourites(&[]);
    assert!(win.channels.iter().all(|c| !c.favourite));

    let mut session = DesktopSession::open(win);
    assert!(session.is_window_open());
    assert!(session.is_daemon_running());
    session.close_window();
    assert!(!session.is_window_open());
    assert!(session.is_daemon_running());
}
