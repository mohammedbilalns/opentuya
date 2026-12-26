//! Tray quick-action sync, missing-host fallback, deduplicated notifications, and lifecycle.

use std::collections::{BTreeMap, HashSet};
use tuya_domain::{ChannelId, ConnectionState, DeviceId};

/// Default launcher command preserved when no tray host is available.
pub const DEFAULT_LAUNCHER_COMMAND: &str = "tuya-desktop";

/// Tray host availability check result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayHostStatus {
    Present,
    Missing { fallback_launcher: String },
}

impl TrayHostStatus {
    /// Detect whether a StatusNotifierWatcher host is present while preserving the launcher.
    pub fn detect(has_tray_watcher: bool, launcher: &str) -> Self {
        if has_tray_watcher {
            Self::Present
        } else {
            Self::Missing {
                fallback_launcher: launcher.to_owned(),
            }
        }
    }
}

/// Favourite quick-action displayed inside the standalone tray menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayFavourite {
    pub channel_id: ChannelId,
    pub label: String,
    pub observed_on: Option<bool>,
}

/// Synchronizes tray favourite items with incoming physical or command observations.
#[derive(Debug, Default)]
pub struct TrayState {
    favourites: BTreeMap<ChannelId, TrayFavourite>,
}

impl TrayState {
    pub fn set_favourites(&mut self, items: impl IntoIterator<Item = TrayFavourite>) {
        self.favourites.clear();
        for item in items {
            self.favourites.insert(item.channel_id.clone(), item);
        }
    }

    pub fn favourites(&self) -> Vec<&TrayFavourite> {
        self.favourites.values().collect()
    }

    /// Update matching favourite state when a physical switch or remote report arrives.
    pub fn apply_observation(&mut self, channel_id: &ChannelId, on: bool) -> bool {
        let Some(entry) = self.favourites.get_mut(channel_id) else {
            return false;
        };
        entry.observed_on = Some(on);
        true
    }
}

/// Redacted desktop notification emitted on state transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfflineNotification {
    pub title: String,
    pub body: String,
}

/// Deduplicates repeated offline alerts and hides private details on the lock screen.
#[derive(Debug, Default)]
pub struct OfflineNotifier {
    notified_offline: HashSet<DeviceId>,
}

impl OfflineNotifier {
    /// Emit at most one notification per offline outage; reset once the device recovers.
    pub fn on_connection_state(
        &mut self,
        device_id: &DeviceId,
        display_name: &str,
        state: ConnectionState,
        screen_locked: bool,
    ) -> Option<OfflineNotification> {
        match state {
            ConnectionState::Offline => {
                if !self.notified_offline.insert(device_id.clone()) {
                    return None;
                }
                if screen_locked {
                    return Some(OfflineNotification {
                        title: "Smart home status".to_owned(),
                        body: "A controller device is offline.".to_owned(),
                    });
                }
                Some(OfflineNotification {
                    title: "Device offline".to_owned(),
                    body: format!("{display_name} is unreachable on the local network."),
                })
            }
            ConnectionState::Online => {
                self.notified_offline.remove(device_id);
                None
            }
            ConnectionState::Locked
            | ConnectionState::Connecting
            | ConnectionState::Stale
            | ConnectionState::Unsupported => None,
        }
    }
}

/// Service lifecycle events handled by the daemon and tray integration layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleEvent {
    Login,
    Logout,
    Suspend,
    Resume,
    CrashRecovered,
    KeyringLocked,
    KeyringUnlocked,
}

/// Current lifecycle status tracked independently of the GTK window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceLifecycle {
    Stopped,
    Running,
    StaleSuspended,
    LockedKeyring,
}

impl ServiceLifecycle {
    pub fn apply(self, event: LifecycleEvent) -> Self {
        match event {
            LifecycleEvent::Login | LifecycleEvent::Resume | LifecycleEvent::CrashRecovered => {
                if self == Self::LockedKeyring {
                    Self::LockedKeyring
                } else {
                    Self::Running
                }
            }
            LifecycleEvent::Logout => Self::Stopped,
            LifecycleEvent::Suspend => Self::StaleSuspended,
            LifecycleEvent::KeyringLocked => Self::LockedKeyring,
            LifecycleEvent::KeyringUnlocked => Self::Running,
        }
    }
}
