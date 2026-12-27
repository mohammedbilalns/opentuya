//! High-contrast and persisted appearance preference wiring for the GTK shell.

use crate::gui_helpers::{ToggleCallback, VoidCallback, spawn_ipc};
use crate::gui_ipc::IpcWorker;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

const HIGH_CONTRAST_CSS: &str = "
.high-contrast-root button, .high-contrast-root row {
  outline: 2px solid currentColor;
  font-weight: 600;
}
";

pub fn install_high_contrast_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(HIGH_CONTRAST_CSS);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

pub struct ThemeWiring {
    pub client: IpcWorker,
    pub selected_home: Rc<RefCell<Option<String>>>,
    pub high_contrast: Rc<RefCell<bool>>,
    pub refresh: VoidCallback,
    pub window: adw::ApplicationWindow,
    pub status_label: gtk::Label,
}

pub fn wire_theme_controls(wiring: ThemeWiring) -> ToggleCallback {
    let ThemeWiring {
        client,
        selected_home,
        high_contrast,
        refresh,
        window,
        status_label,
    } = wiring;
    let win_t = window.downgrade();
    let status_label = status_label.downgrade();
    Rc::new(move |on: bool| {
        let Some(win_t) = win_t.upgrade() else {
            return;
        };
        *high_contrast.borrow_mut() = on;
        if on {
            win_t.add_css_class("high-contrast-root");
        } else {
            win_t.remove_css_class("high-contrast-root");
        }
        // Always persist "system" so the app follows the desktop color scheme.
        let payload = json!({
            "theme": "system",
            "high_contrast": on,
            "last_home_id": *selected_home.borrow(),
        });
        save_prefs(
            client.clone(),
            payload,
            Rc::clone(&refresh),
            status_label.clone(),
        );
    })
}

pub fn load_theme_prefs(
    snapshot: &Value,
    high_contrast: &Rc<RefCell<bool>>,
    window: &adw::ApplicationWindow,
) {
    let contrast = snapshot
        .get("preferences")
        .and_then(|p| p.get("high_contrast"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    *high_contrast.borrow_mut() = contrast;
    if contrast {
        window.add_css_class("high-contrast-root");
    } else {
        window.remove_css_class("high-contrast-root");
    }
}

fn save_prefs(
    client: IpcWorker,
    payload: Value,
    refresh: VoidCallback,
    status_label: gtk::glib::WeakRef<gtk::Label>,
) {
    spawn_ipc(
        client,
        "prefs.save",
        None,
        None,
        None,
        None,
        None,
        Some(payload),
        move |result| match result {
            Ok(_) => refresh(),
            Err(error) => {
                if let Some(label) = status_label.upgrade() {
                    label.set_text("Preferences could not be saved");
                    label.set_tooltip_text(Some(&error));
                }
            }
        },
    );
}
