//! Shared GTK4/Libadwaita helpers, async IPC wrapper, and human-readable formatters.

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use tuya_desktop::ipc_client::DesktopIpcClient;

/// Shared context passed into every live page builder.
pub type VoidCallback = Rc<RefCell<Box<dyn Fn()>>>;
pub type TabCallback = Rc<RefCell<Box<dyn Fn(&str)>>>;
pub type ToggleCallback = Rc<RefCell<Box<dyn Fn(bool)>>>;

#[derive(Clone)]
pub struct UiCtx {
    pub client: DesktopIpcClient,
    pub snapshot: Value,
    pub home_id: String,
    pub status_label: gtk::Label,
    pub refresh: VoidCallback,
    pub switch_tab: TabCallback,
    pub room_filter: Rc<RefCell<String>>,
    pub theme_dark: Rc<RefCell<bool>>,
    pub high_contrast: Rc<RefCell<bool>>,
    pub apply_theme: ToggleCallback,
    pub apply_contrast: ToggleCallback,
}

impl UiCtx {
    pub fn notify(&self, msg: &str) {
        self.status_label.set_text(msg);
        self.status_label.set_tooltip_text(Some(msg));
    }

    pub fn reload(&self) {
        (self.refresh.borrow())();
    }

    pub fn go_tab(&self, name: &str) {
        (self.switch_tab.borrow())(name);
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
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 18);
    vbox.set_margin_top(18);
    vbox.set_margin_bottom(24);
    vbox.set_margin_start(16);
    vbox.set_margin_end(16);
    let clamp = adw::Clamp::builder()
        .maximum_size(860)
        .tightening_threshold(580)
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
    let group = adw::PreferencesGroup::builder()
        .title(adw::glib::markup_escape_text(title))
        .build();
    if let Some(desc) = description {
        group.set_description(Some(&adw::glib::markup_escape_text(desc)));
    }
    group
}

pub fn plain_row(title: &str, subtitle: Option<&str>) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_title(title);
    if let Some(sub) = subtitle {
        row.set_subtitle(sub);
    }
    row
}

pub fn empty_row(title: &str, subtitle: &str) -> adw::ActionRow {
    plain_row(title, Some(subtitle))
}

pub fn plain_expander(title: &str, subtitle: Option<&str>) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::new();
    row.set_use_markup(false);
    row.set_title(title);
    if let Some(sub) = subtitle {
        row.set_subtitle(sub);
    }
    row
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

pub fn confirm_dialog<F>(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    confirm_label: &str,
    destructive: bool,
    on_confirm: F,
) where
    F: FnOnce() + 'static,
{
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("confirm", confirm_label);
    dialog.set_response_appearance(
        "confirm",
        if destructive {
            adw::ResponseAppearance::Destructive
        } else {
            adw::ResponseAppearance::Suggested
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let callback = RefCell::new(Some(on_confirm));
    dialog.connect_response(None, move |_, response| {
        if response == "confirm"
            && let Some(cb) = callback.borrow_mut().take()
        {
            cb();
        }
    });
    dialog.present(Some(parent));
}

/// Run an IPC call on a background OS thread so the GTK main thread never stalls.
#[allow(clippy::too_many_arguments)]
pub fn spawn_ipc<F>(
    client: DesktopIpcClient,
    op: &'static str,
    home: Option<String>,
    channel: Option<String>,
    group: Option<String>,
    value: Option<bool>,
    expected_revision: Option<u64>,
    payload: Option<Value>,
    on_done: F,
) where
    F: FnOnce(Result<Value, String>) + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let res = client.call(
            op,
            home.as_deref(),
            channel.as_deref(),
            group.as_deref(),
            value,
            expected_revision,
            payload,
        );
        let _ = tx.send(res);
    });
    let cb = RefCell::new(Some(on_done));
    adw::glib::timeout_add_local(std::time::Duration::from_millis(20), move || {
        match rx.try_recv() {
            Ok(res) => {
                if let Some(f) = cb.borrow_mut().take() {
                    f(res);
                }
                adw::glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => adw::glib::ControlFlow::Break,
            Err(std::sync::mpsc::TryRecvError::Empty) => adw::glib::ControlFlow::Continue,
        }
    });
}
