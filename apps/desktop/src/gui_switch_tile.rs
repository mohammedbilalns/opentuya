//! Smart Life-style switch card tile used by the Home grid.

use crate::gui_format::parse_observation_summary;
use crate::gui_helpers::{UiCtx, b, s, show_message_dialog, spawn_ipc};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

fn apply_tile_visuals(
    icon: &gtk::Image,
    toggle: &gtk::Switch,
    sub_lbl: &gtk::Label,
    ch_name: &str,
    room: &str,
    obs: Option<bool>,
    obs_txt: &str,
) {
    let is_on = obs == Some(true);
    icon.set_icon_name(Some(if is_on {
        "display-brightness-symbolic"
    } else {
        "media-playback-stop-symbolic"
    }));
    if is_on {
        icon.remove_css_class("dim-label");
        icon.add_css_class("accent");
    } else {
        icon.remove_css_class("accent");
        icon.add_css_class("dim-label");
    }
    sub_lbl.set_text(&format!("{room} · {obs_txt}"));
    toggle.update_property(&[gtk::accessible::Property::Label(&format!(
        "{ch_name} ({room}) — {obs_txt}"
    ))]);
}

pub fn build_switch_tile(ctx: &UiCtx, ch: &Value) -> gtk::Box {
    let ch_id = s(ch, "id");
    let ch_name = s(ch, "name");
    let room = ch
        .get("room_name")
        .and_then(Value::as_str)
        .unwrap_or("Unassigned");
    let (obs, obs_txt) = parse_observation_summary(ch.get("value_json").and_then(Value::as_str));
    let fav = b(ch, "favourite");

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
    let icon = gtk::Image::from_icon_name(if obs == Some(true) {
        "display-brightness-symbolic"
    } else {
        "media-playback-stop-symbolic"
    });
    if obs == Some(true) {
        icon.add_css_class("accent");
    } else {
        icon.add_css_class("dim-label");
    }
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let fav_btn = gtk::ToggleButton::new();
    fav_btn.set_icon_name(if fav {
        "starred-symbolic"
    } else {
        "non-starred-symbolic"
    });
    fav_btn.add_css_class("flat");
    fav_btn.set_active(fav);
    fav_btn.set_tooltip_text(Some("Star favourite"));
    let ctx_f = ctx.clone();
    let cid_f = ch_id.clone();
    fav_btn.connect_toggled(move |btn| {
        btn.set_sensitive(false);
        let op = if btn.is_active() {
            "favourite.set"
        } else {
            "favourite.remove"
        };
        let btn_done = btn.clone();
        let ctx_done = ctx_f.clone();
        spawn_ipc(
            ctx_f.client.clone(),
            op,
            Some(ctx_f.home_id.clone()),
            Some(cid_f.clone()),
            None,
            None,
            None,
            None,
            move |res| match res {
                Ok(_) => ctx_done.reload(),
                Err(err) => {
                    btn_done.set_sensitive(true);
                    show_message_dialog(&btn_done, "Favourite failed", &err);
                    ctx_done.reload();
                }
            },
        );
    });

    let toggle = gtk::Switch::new();
    toggle.set_active(obs.unwrap_or(false));
    toggle.set_valign(gtk::Align::Center);
    toggle.update_property(&[gtk::accessible::Property::Label(&format!(
        "{ch_name} ({room}) — {obs_txt}"
    ))]);

    top.append(&icon);
    top.append(&spacer);
    top.append(&fav_btn);
    top.append(&toggle);

    let title_lbl = gtk::Label::new(Some(&ch_name));
    title_lbl.set_xalign(0.0);
    title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title_lbl.add_css_class("heading");

    let sub_lbl = gtk::Label::new(Some(&format!("{room} · {obs_txt}")));
    sub_lbl.set_xalign(0.0);
    sub_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
    sub_lbl.add_css_class("dim-label");

    let ctx_s = ctx.clone();
    let cid_s = ch_id;
    let icon_s = icon.clone();
    let sub_s = sub_lbl.clone();
    let name_s = ch_name;
    let room_s = room.to_owned();
    let last_state = Rc::new(RefCell::new((obs, obs_txt)));
    let reverting = Rc::new(Cell::new(false));
    toggle.connect_state_set(move |sw, desired| {
        if reverting.get() {
            return gtk::glib::Propagation::Stop;
        }
        sw.set_sensitive(false);
        let word = if desired { "On" } else { "Off" };
        sub_s.set_text(&format!("{room_s} · Switching {word}…"));
        let sw_done = sw.clone();
        let icon_done = icon_s.clone();
        let sub_done = sub_s.clone();
        let name_done = name_s.clone();
        let room_done = room_s.clone();
        let last_done = Rc::clone(&last_state);
        let reverting_done = Rc::clone(&reverting);
        let ctx_done = ctx_s.clone();
        spawn_ipc(
            ctx_s.client.clone(),
            "channel.set",
            Some(ctx_s.home_id.clone()),
            Some(cid_s.clone()),
            None,
            Some(desired),
            None,
            None,
            move |res| {
                sw_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        let status = s(&resp, "status");
                        let msg = s(&resp, "message");
                        ctx_done.notify(&format!("{status}: {msg}"));
                        if status == "confirmed" {
                            *last_done.borrow_mut() = (Some(desired), word.to_owned());
                            sw_done.set_state(desired);
                            apply_tile_visuals(
                                &icon_done,
                                &sw_done,
                                &sub_done,
                                &name_done,
                                &room_done,
                                Some(desired),
                                word,
                            );
                        } else {
                            ctx_done.reload();
                        }
                    }
                    Err(err) => {
                        let (prev_obs, prev_txt) = last_done.borrow().clone();
                        let prev_active = prev_obs.unwrap_or(false);
                        reverting_done.set(true);
                        sw_done.set_active(prev_active);
                        sw_done.set_state(prev_active);
                        reverting_done.set(false);
                        apply_tile_visuals(
                            &icon_done, &sw_done, &sub_done, &name_done, &room_done, prev_obs,
                            &prev_txt,
                        );
                        ctx_done.notify(&err);
                        show_message_dialog(&sw_done, "Switch failed", &err);
                    }
                }
            },
        );
        gtk::glib::Propagation::Stop
    });

    inner.append(&top);
    inner.append(&title_lbl);
    inner.append(&sub_lbl);
    card.append(&inner);
    card
}
