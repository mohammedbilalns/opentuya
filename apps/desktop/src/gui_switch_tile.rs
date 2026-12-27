//! Switch card widgets and their confirmed and pending display state.

use crate::gui_format::parse_observation_summary;
use crate::gui_helpers::{UiCtx, b, s, show_message_dialog, spawn_ipc};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

#[derive(PartialEq, Eq)]
struct Observation {
    value: Option<bool>,
    summary: String,
    revision: Option<u64>,
}

impl Observation {
    fn from_channel(channel: &Value) -> Self {
        let (value, summary) =
            parse_observation_summary(channel.get("value_json").and_then(Value::as_str));
        Self {
            value,
            summary,
            revision: channel["revision"].as_u64(),
        }
    }
}

pub struct SwitchTile {
    toggle: gtk::glib::WeakRef<gtk::Switch>,
    icon: gtk::Image,
    subtitle: gtk::Label,
    name: String,
    room: String,
    observed: RefCell<Observation>,
    pending: Cell<bool>,
    updating: Cell<bool>,
}

impl SwitchTile {
    pub fn update(&self, channel: &Value) {
        let next = Observation::from_channel(channel);
        let mut current = self.observed.borrow_mut();
        let visual_change = next.value != current.value || next.summary != current.summary;
        *current = next;
        drop(current);
        if visual_change && !self.pending.get() {
            self.render();
        }
    }

    fn render(&self) {
        let Some(toggle) = self.toggle.upgrade() else {
            return;
        };
        let observed = self.observed.borrow();
        let on = observed.value == Some(true);
        self.updating.set(true);
        toggle.set_active(on);
        toggle.set_state(on);
        self.updating.set(false);
        self.icon.set_icon_name(Some(if on {
            "display-brightness-symbolic"
        } else {
            "media-playback-stop-symbolic"
        }));
        self.icon
            .set_css_classes(if on { &["accent"] } else { &["dim-label"] });
        self.subtitle
            .set_text(&format!("{} · {}", self.room, observed.summary));
        toggle.update_property(&[gtk::accessible::Property::Label(&format!(
            "{} ({}) — {}",
            self.name, self.room, observed.summary
        ))]);
    }
}

pub fn build_switch_tile(ctx: &UiCtx, channel: &Value) -> (gtk::Box, Weak<SwitchTile>) {
    let id = s(channel, "id");
    let name = s(channel, "name");
    let room = channel["room_name"].as_str().unwrap_or("Unassigned");
    let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    card.add_css_class("card");
    card.set_margin_top(2);
    card.set_margin_bottom(2);

    let inner = gtk::Box::new(gtk::Orientation::Vertical, 10);
    inner.set_margin_top(14);
    inner.set_margin_bottom(14);
    inner.set_margin_start(14);
    inner.set_margin_end(14);

    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let icon = gtk::Image::new();
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let favourite = build_favourite(ctx, &id, b(channel, "favourite"));

    let toggle = gtk::Switch::new();
    toggle.set_valign(gtk::Align::Center);
    let title = gtk::Label::new(Some(&name));
    title.set_xalign(0.0);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.add_css_class("heading");
    let subtitle = gtk::Label::new(None);
    subtitle.set_xalign(0.0);
    subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
    subtitle.add_css_class("dim-label");

    top.append(&icon);
    top.append(&spacer);
    top.append(&favourite);
    top.append(&toggle);
    inner.append(&top);
    inner.append(&title);
    inner.append(&subtitle);
    card.append(&inner);

    let state = Rc::new(SwitchTile {
        toggle: toggle.downgrade(),
        icon,
        subtitle,
        name,
        room: room.to_owned(),
        observed: RefCell::new(Observation::from_channel(channel)),
        pending: Cell::new(false),
        updating: Cell::new(false),
    });
    state.render();
    let for_updates = Rc::downgrade(&state);
    let ctx = ctx.clone();
    toggle.connect_state_set(move |_, desired| {
        if !state.updating.get() && !state.pending.get() && ctx.is_current() {
            set_switch(&state, &ctx, &id, desired);
        }
        gtk::glib::Propagation::Stop
    });
    (card, for_updates)
}

fn build_favourite(ctx: &UiCtx, id: &str, favourite: bool) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::new();
    button.set_icon_name(if favourite {
        "starred-symbolic"
    } else {
        "non-starred-symbolic"
    });
    button.add_css_class("flat");
    button.set_active(favourite);
    button.set_tooltip_text(Some("Star favourite"));
    let ctx = ctx.clone();
    let id = id.to_owned();
    let resetting = Rc::new(Cell::new(false));
    button.connect_toggled(move |button| {
        if resetting.get() || !ctx.is_current() {
            return;
        }
        button.set_sensitive(false);
        let op = if button.is_active() {
            "favourite.set"
        } else {
            "favourite.remove"
        };
        let button = button.downgrade();
        let resetting = Rc::clone(&resetting);
        let ctx = ctx.clone();
        spawn_ipc(
            ctx.client.clone(),
            op,
            Some(ctx.home_id.clone()),
            Some(id.clone()),
            None,
            None,
            None,
            None,
            move |result| {
                if let Some(button) = button.upgrade() {
                    button.set_sensitive(true);
                    if let Err(error) = result {
                        resetting.set(true);
                        button.set_active(favourite);
                        resetting.set(false);
                        show_message_dialog(&button, "Favourite failed", &error);
                    }
                }
                ctx.reload();
            },
        );
    });
    button
}

fn set_switch(state: &Rc<SwitchTile>, ctx: &UiCtx, id: &str, desired: bool) {
    let Some(toggle) = state.toggle.upgrade() else {
        return;
    };
    state.pending.set(true);
    toggle.set_sensitive(false);
    let word = if desired { "On" } else { "Off" };
    state
        .subtitle
        .set_text(&format!("{} · Switching {word}…", state.room));
    let revision = state.observed.borrow().revision;
    let state = Rc::downgrade(state);
    let ctx = ctx.clone();
    spawn_ipc(
        ctx.client.clone(),
        "channel.set",
        Some(ctx.home_id.clone()),
        Some(id.to_owned()),
        None,
        Some(desired),
        None,
        None,
        move |result| {
            if ctx.is_current() {
                if let Some(state) = state.upgrade() {
                    state.pending.set(false);
                    if let Some(toggle) = state.toggle.upgrade() {
                        toggle.set_sensitive(true);
                        match &result {
                            Ok(response) => {
                                let status = s(response, "status");
                                ctx.notify(&format!("{status}: {}", s(response, "message")));
                                let mut observed = state.observed.borrow_mut();
                                if status == "confirmed" && observed.revision == revision {
                                    observed.value = Some(desired);
                                    observed.summary = word.to_owned();
                                }
                            }
                            Err(error) => {
                                ctx.notify(error);
                                show_message_dialog(&toggle, "Switch failed", error);
                            }
                        }
                        state.render();
                    }
                }
                if result.is_ok() {
                    ctx.reload();
                }
            }
        },
    );
}
