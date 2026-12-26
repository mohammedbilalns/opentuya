//! Theme, high-contrast, and persisted preference wiring for the GTK shell.

use crate::gui_helpers::{ToggleCallback, VoidCallback};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;
use tuya_desktop::ipc_client::DesktopIpcClient;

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
    pub client: DesktopIpcClient,
    pub selected_home: Rc<RefCell<Option<String>>>,
    pub theme_dark: Rc<RefCell<bool>>,
    pub high_contrast: Rc<RefCell<bool>>,
    pub updating_theme: Rc<RefCell<bool>>,
    pub refresh: VoidCallback,
    pub theme_btn: gtk::ToggleButton,
    pub window: adw::ApplicationWindow,
}

pub fn wire_theme_controls(wiring: ThemeWiring) -> (ToggleCallback, ToggleCallback) {
    let ThemeWiring {
        client,
        selected_home,
        theme_dark,
        high_contrast,
        updating_theme,
        refresh,
        theme_btn,
        window,
    } = wiring;
    let apply_theme_slot: ToggleCallback = Rc::new(RefCell::new(Box::new(|_| {})));
    let apply_contrast_slot: ToggleCallback = Rc::new(RefCell::new(Box::new(|_| {})));

    {
        let client_t = client.clone();
        let home_t = Rc::clone(&selected_home);
        let dark_t = Rc::clone(&theme_dark);
        let contrast_t = Rc::clone(&high_contrast);
        let guard_t = Rc::clone(&updating_theme);
        let btn_t = theme_btn.clone();
        *apply_theme_slot.borrow_mut() = Box::new(move |dark: bool| {
            *dark_t.borrow_mut() = dark;
            *guard_t.borrow_mut() = true;
            btn_t.set_active(dark);
            btn_t.set_icon_name(if dark {
                "night-light-symbolic"
            } else {
                "weather-clear-symbolic"
            });
            btn_t.set_tooltip_text(Some(if dark {
                "Switch to light theme"
            } else {
                "Switch to dark theme"
            }));
            *guard_t.borrow_mut() = false;
            adw::StyleManager::default().set_color_scheme(if dark {
                adw::ColorScheme::ForceDark
            } else {
                adw::ColorScheme::ForceLight
            });
            let payload = json!({
                "theme": if dark { "dark" } else { "light" },
                "high_contrast": *contrast_t.borrow(),
                "last_home_id": *home_t.borrow(),
            });
            save_prefs(client_t.clone(), payload);
        });
    }

    {
        let client_t = client.clone();
        let home_t = Rc::clone(&selected_home);
        let dark_t = Rc::clone(&theme_dark);
        let contrast_t = Rc::clone(&high_contrast);
        let win_t = window;
        *apply_contrast_slot.borrow_mut() = Box::new(move |on: bool| {
            *contrast_t.borrow_mut() = on;
            if on {
                win_t.add_css_class("high-contrast-root");
            } else {
                win_t.remove_css_class("high-contrast-root");
            }
            let payload = json!({
                "theme": if *dark_t.borrow() { "dark" } else { "light" },
                "high_contrast": on,
                "last_home_id": *home_t.borrow(),
            });
            save_prefs(client_t.clone(), payload);
        });
    }

    let apply_t = Rc::clone(&apply_theme_slot);
    let guard_t = Rc::clone(&updating_theme);
    let refresh_t = refresh;
    theme_btn.connect_toggled(move |btn| {
        if *guard_t.borrow() {
            return;
        }
        (apply_t.borrow())(btn.is_active());
        (refresh_t.borrow())();
    });

    (apply_theme_slot, apply_contrast_slot)
}

pub fn load_theme_prefs(
    snapshot: &Value,
    theme_dark: &Rc<RefCell<bool>>,
    high_contrast: &Rc<RefCell<bool>>,
    updating_theme: &Rc<RefCell<bool>>,
    theme_btn: &gtk::ToggleButton,
    window: &adw::ApplicationWindow,
) {
    let prefs = snapshot.get("preferences");
    let dark = prefs.and_then(|p| p.get("theme")).and_then(Value::as_str) == Some("dark");
    let contrast = prefs
        .and_then(|p| p.get("high_contrast"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    *theme_dark.borrow_mut() = dark;
    *high_contrast.borrow_mut() = contrast;
    *updating_theme.borrow_mut() = true;
    theme_btn.set_active(dark);
    theme_btn.set_icon_name(if dark {
        "night-light-symbolic"
    } else {
        "weather-clear-symbolic"
    });
    theme_btn.set_tooltip_text(Some(if dark {
        "Switch to light theme"
    } else {
        "Switch to dark theme"
    }));
    *updating_theme.borrow_mut() = false;
    adw::StyleManager::default().set_color_scheme(if dark {
        adw::ColorScheme::ForceDark
    } else {
        adw::ColorScheme::ForceLight
    });
    if contrast {
        window.add_css_class("high-contrast-root");
    } else {
        window.remove_css_class("high-contrast-root");
    }
}

fn save_prefs(client: DesktopIpcClient, payload: Value) {
    std::thread::spawn(move || {
        let _ = client.call("prefs.save", None, None, None, None, None, Some(payload));
    });
}
