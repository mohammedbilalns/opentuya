//! Pure GTK-independent desktop view model, states, accessibility, and lifecycle.

use tuya_domain::trace::mask_identifier;
use tuya_domain::{
    ChannelId, ChannelKind, ConnectionState, Device, DeviceId, HomeId, PropertyValue,
};

/// Narrow viewport threshold where the split sidebar collapses into an overlay.
pub const NARROW_WIDTH_PX: i32 = 600;

/// Supported color theme preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
}

/// Responsive layout mode driven by window width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutMode {
    Wide,
    NarrowCollapsed,
}

impl LayoutMode {
    pub fn from_width(width_px: i32) -> Self {
        if width_px <= NARROW_WIDTH_PX {
            Self::NarrowCollapsed
        } else {
            Self::Wide
        }
    }
}

/// Active sidebar section / view page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveSection {
    Favourites,
    Room(String),
    Unassigned,
    Groups,
    Inspector,
}

/// High-level screen state rendered in the desktop window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenState {
    Ready,
    Empty,
    Loading,
    Locked,
    Offline,
    PermissionDenied,
    PartialSupport,
}

impl ScreenState {
    pub fn title(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Empty => "No devices enrolled",
            Self::Loading => "Loading home state…",
            Self::Locked => "Keyring locked",
            Self::Offline => "Controller or device offline",
            Self::PermissionDenied => "Permission denied",
            Self::PartialSupport => "Partial device support",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::Ready => "All visible controls are up to date.",
            Self::Empty => "Import a TinyTuya export to enroll your first module.",
            Self::Loading => "Subscribing to live state before requesting snapshots.",
            Self::Locked => "Unlock the OS keyring and retry. Plaintext fallback is disabled.",
            Self::Offline => "Check local Wi-Fi reachability and daemon status.",
            Self::PermissionDenied => {
                "Your account lacks permission to view or control this target."
            }
            Self::PartialSupport => {
                "Unverified or unknown properties remain read-only in Inspector."
            }
        }
    }
}

/// Renderable row for a verified switch channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRowView {
    pub channel_id: ChannelId,
    pub room_label: String,
    pub display_label: String,
    pub confirmed_state: Option<bool>,
    pub pending_desired: Option<bool>,
    pub stale: bool,
    pub last_observed_label: Option<String>,
    pub favourite: bool,
}

impl ChannelRowView {
    /// Separate confirmed observation text from pending desired intent.
    pub fn state_caption(&self) -> String {
        let confirmed = match self.confirmed_state {
            Some(true) => "Confirmed: On",
            Some(false) => "Confirmed: Off",
            None => "Confirmed: Unknown",
        };
        let mut parts = vec![confirmed.to_owned()];
        if let Some(desired) = self.pending_desired {
            let word = if desired { "On" } else { "Off" };
            parts.push(format!("Desired: {word} (pending)"));
        }
        if self.stale
            && let Some(ts) = &self.last_observed_label
        {
            parts.push(format!("Last seen: {ts}"));
        }
        parts.join(" · ")
    }

    /// Keyboard/screen-reader label for this switch row.
    pub fn accessible_label(&self) -> String {
        format!(
            "{} ({}) — {}",
            self.display_label,
            self.room_label,
            self.state_caption()
        )
    }
}

/// Read-only inspector entry for a device channel or optional property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectorRow {
    pub device_id: DeviceId,
    pub channel_id: ChannelId,
    pub name: String,
    pub kind: ChannelKind,
    pub lan_dp: Option<u16>,
    pub cloud_code: Option<String>,
    pub lan_verified: bool,
    pub cloud_verified: bool,
    pub writable: bool,
}

/// Redacted diagnostics summary safe to render in the desktop UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaskedDeviceDiagnostics {
    pub device_id: DeviceId,
    pub name: String,
    pub masked_vendor_id: String,
    pub state: ConnectionState,
    pub total_channels: usize,
    pub verified_switches: usize,
}

impl MaskedDeviceDiagnostics {
    pub fn from_device(device: &Device) -> Self {
        let verified_switches = device
            .channels()
            .iter()
            .filter(|ch| ch.is_lan_writable())
            .count();
        Self {
            device_id: device.id().clone(),
            name: device.name().as_str().to_owned(),
            masked_vendor_id: mask_identifier(device.vendor_id()),
            state: device.state(),
            total_channels: device.channels().len(),
            verified_switches,
        }
    }
}

/// Group action preview showing exact affected channel counts before dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupPreview {
    pub group_id: String,
    pub name: String,
    pub channels: Vec<ChannelId>,
}

impl GroupPreview {
    pub fn affected_count(&self) -> usize {
        self.channels.len()
    }
}

/// Per-channel outcome displayed after a bulk group action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupChannelOutcome {
    pub channel_id: ChannelId,
    pub status: &'static str,
    pub detail: String,
}

/// Window resource state dropped on close without stopping the background daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowState {
    pub selected_home: Option<HomeId>,
    pub section: ActiveSection,
    pub screen_state: ScreenState,
    pub theme: ThemeChoice,
    pub high_contrast: bool,
    pub layout: LayoutMode,
    pub connection_status: String,
    pub channels: Vec<ChannelRowView>,
    pub inspector: Vec<InspectorRow>,
    pub diagnostics: Vec<MaskedDeviceDiagnostics>,
    pub groups: Vec<GroupPreview>,
    pub last_group_results: Vec<GroupChannelOutcome>,
}

impl WindowState {
    /// Deterministic keyboard Tab focus order across header, sidebar, and main view.
    pub fn focus_order(&self) -> Vec<String> {
        let mut order = vec![
            "header.home_selector".to_owned(),
            "header.connection_status".to_owned(),
            "header.theme_toggle".to_owned(),
            "header.contrast_toggle".to_owned(),
            "sidebar.favourites".to_owned(),
            "sidebar.groups".to_owned(),
            "sidebar.inspector".to_owned(),
        ];
        for ch in &self.channels {
            order.push(format!("channel.{}", ch.channel_id));
        }
        order
    }

    /// Filter visible favourites down to currently authorized channels.
    pub fn filter_favourites(&mut self, authorized_ids: &[ChannelId]) {
        for ch in &mut self.channels {
            if !authorized_ids.contains(&ch.channel_id) {
                ch.favourite = false;
            }
        }
    }

    /// Build synthetic preview data from domain fixtures (no real hardware required).
    pub fn from_synthetic_fixtures() -> Result<Self, String> {
        let devices = tuya_domain::fixtures::all_devices().map_err(|e| e.to_string())?;
        let mut channels = Vec::new();
        let mut inspector = Vec::new();
        let mut diagnostics = Vec::new();
        let mut has_partial = false;

        for device in &devices {
            diagnostics.push(MaskedDeviceDiagnostics::from_device(device));
            for ch in device.channels() {
                inspector.push(InspectorRow {
                    device_id: device.id().clone(),
                    channel_id: ch.id().clone(),
                    name: ch.name().as_str().to_owned(),
                    kind: ch.kind(),
                    lan_dp: ch.lan_dp(),
                    cloud_code: ch.cloud_code().map(str::to_owned),
                    lan_verified: ch.lan_verified(),
                    cloud_verified: ch.cloud_verified(),
                    writable: ch.is_lan_writable(),
                });
                if ch.kind() == ChannelKind::Switch && ch.is_lan_writable() {
                    let confirmed_state = ch.observed().and_then(|o| match o.value {
                        PropertyValue::Bool(b) => Some(b),
                        _ => None,
                    });
                    let stale = device.state() == ConnectionState::Offline;
                    channels.push(ChannelRowView {
                        channel_id: ch.id().clone(),
                        room_label: device.name().as_str().to_owned(),
                        display_label: ch.name().as_str().to_owned(),
                        confirmed_state,
                        pending_desired: (ch.id().as_str() == "ch_syn_eight_1").then_some(true),
                        stale,
                        last_observed_label: stale.then(|| "1970-01-01T00:00Z (stale)".to_owned()),
                        favourite: ch.id().as_str() == "ch_syn_eight_1",
                    });
                } else {
                    has_partial = true;
                }
            }
        }

        let groups = vec![GroupPreview {
            group_id: "evening-lights".to_owned(),
            name: "Evening Lights".to_owned(),
            channels: channels
                .iter()
                .take(2)
                .map(|c| c.channel_id.clone())
                .collect(),
        }];

        Ok(Self {
            selected_home: Some(HomeId::new("h_syn_main").map_err(|e| e.to_string())?),
            section: ActiveSection::Favourites,
            screen_state: if has_partial {
                ScreenState::PartialSupport
            } else {
                ScreenState::Ready
            },
            theme: ThemeChoice::System,
            high_contrast: false,
            layout: LayoutMode::Wide,
            connection_status: "Connected (simulated)".to_owned(),
            channels,
            inspector,
            diagnostics,
            groups,
            last_group_results: Vec::new(),
        })
    }
}

/// Top-level desktop session proving window closure leaves the daemon running.
#[derive(Debug)]
pub struct DesktopSession {
    window: Option<WindowState>,
    daemon_running: bool,
}

impl DesktopSession {
    pub fn open(window: WindowState) -> Self {
        Self {
            window: Some(window),
            daemon_running: true,
        }
    }

    pub fn window(&self) -> Option<&WindowState> {
        self.window.as_ref()
    }

    pub fn window_mut(&mut self) -> Option<&mut WindowState> {
        self.window.as_mut()
    }

    pub fn is_window_open(&self) -> bool {
        self.window.is_some()
    }

    pub fn is_daemon_running(&self) -> bool {
        self.daemon_running
    }

    /// Release all main-window resources without stopping the controller daemon.
    pub fn close_window(&mut self) {
        self.window = None;
    }
}
