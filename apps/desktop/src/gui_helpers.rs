//! Shared GTK4/Libadwaita UI helpers for live daemon pages.

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use tuya_desktop::ipc_client::DesktopIpcClient;

/// Shared context passed into every live page builder.
#[derive(Clone)]
pub struct UiCtx {
    pub client: DesktopIpcClient,
    pub snapshot: Value,
    pub home_id: String,
    pub status_label: gtk::Label,
    pub refresh: Rc<RefCell<Box<dyn Fn()>>>,
}

impl UiCtx {
    pub fn notify(&self, msg: &str) {
        self.status_label.set_text(msg);
    }

    pub fn reload(&self) {
        (self.refresh.borrow())();
    }

    pub fn has_feature(&self, name: &str) -> bool {
        self.snapshot
            .get("features")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(name)))
    }

    pub fn arr(&self, key: &str) -> Vec<Value> {
        self.snapshot
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }
}

pub fn page_container() -> (gtk::ScrolledWindow, gtk::Box) {
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 14);
    vbox.set_margin_top(16);
    vbox.set_margin_bottom(16);
    vbox.set_margin_start(16);
    vbox.set_margin_end(16);
    let clamp = adw::Clamp::builder()
        .maximum_size(820)
        .tightening_threshold(560)
        .child(&vbox)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .vexpand(true)
        .build();
    (scroller, vbox)
}

pub fn section_group(title: &str, description: Option<&str>) -> adw::PreferencesGroup {
    let escaped_title = adw::glib::markup_escape_text(title);
    let group = adw::PreferencesGroup::builder()
        .title(escaped_title)
        .build();
    if let Some(desc) = description {
        let escaped_desc = adw::glib::markup_escape_text(desc);
        group.set_description(Some(&escaped_desc));
    }
    group
}

pub fn empty_row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .build()
}

pub fn s(val: &Value, key: &str) -> String {
    val.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

pub fn b(val: &Value, key: &str) -> bool {
    val.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub fn i(val: &Value, key: &str) -> Option<i64> {
    val.get(key).and_then(Value::as_i64)
}

pub fn action_btn(label: &str, suggested: bool) -> gtk::Button {
    let btn = gtk::Button::with_label(label);
    btn.set_valign(gtk::Align::Center);
    if suggested {
        btn.add_css_class("suggested-action");
    }
    btn
}

pub fn destructive_btn(label: &str) -> gtk::Button {
    let btn = gtk::Button::with_label(label);
    btn.set_valign(gtk::Align::Center);
    btn.add_css_class("destructive-action");
    btn
}

pub fn field_entry(placeholder: &str) -> gtk::Entry {
    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some(placeholder));
    entry.set_width_chars(14);
    entry.set_max_width_chars(24);
    entry.set_valign(gtk::Align::Center);
    entry
}

pub fn show_message_dialog(parent: &impl IsA<gtk::Widget>, title: &str, body: &str) {
    let dialog = adw::AlertDialog::builder()
        .heading(title)
        .body(body)
        .build();
    dialog.add_response("ok", "OK");
    dialog.present(Some(parent));
}

pub fn parse_bool_observation(value_json: Option<&str>) -> Option<bool> {
    let raw = value_json?;
    let val: Value = serde_json::from_str(raw).ok()?;
    if let Some(flag) = val.as_bool() {
        return Some(flag);
    }
    if val.get("type").and_then(Value::as_str) == Some("bool") {
        return val.get("value").and_then(Value::as_bool);
    }
    None
}
