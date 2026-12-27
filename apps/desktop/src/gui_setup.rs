//! One-click "Configure Switches" dialog for enabling probed DPs without manual dropdowns.

use crate::gui_format::{is_bool_channel, parse_observation_summary};
use crate::gui_helpers::{
    UiCtx, action_btn, array, b, i, plain_row, s, show_message_dialog, spawn_ipc,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::rc::Rc;

/// Open a clean Smart Life-style checklist dialog for enabling verified switch DPs on one device.
pub fn open_configure_switches_dialog(
    parent: &impl IsA<gtk::Widget>,
    ctx: &UiCtx,
    device_id: &str,
    device_name: &str,
) {
    let snapshot = Rc::clone(&ctx.latest.borrow());
    let channels: Vec<&Value> = array(&snapshot, "channels")
        .iter()
        .filter(|c| s(c, "device_id") == device_id)
        .collect();

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.set_margin_top(12);
    body.set_margin_bottom(12);
    body.set_margin_start(12);
    body.set_margin_end(12);

    let has_dp1 = channels
        .iter()
        .any(|c| i(c, "lan_dp") == Some(1) && is_bool_channel(c));
    let has_dp2 = channels
        .iter()
        .any(|c| i(c, "lan_dp") == Some(2) && is_bool_channel(c));
    let has_dp13 = channels.iter().any(|c| i(c, "lan_dp") == Some(13));
    if has_dp1 && has_dp2 && !has_dp13 {
        let preset_btn = action_btn("Enable 2-Node Preset (DP 1 & DP 2)", true);
        let ctx_pr = ctx.clone();
        let targets: Vec<String> = channels
            .iter()
            .filter(|c| is_bool_channel(c) && matches!(i(c, "lan_dp"), Some(1 | 2)))
            .map(|c| s(c, "id"))
            .collect();
        preset_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            enable_next(ctx_pr.clone(), targets.clone(), btn.clone());
        });
        body.append(&preset_btn);
    }

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");

    for ch in &channels {
        let dp = i(ch, "lan_dp").unwrap_or(0);
        let cid = s(ch, "id");
        let name = s(ch, "name");
        let is_bool = is_bool_channel(ch);
        let enabled = s(ch, "kind") == "switch" && b(ch, "lan_verified");
        let (_, summary) = parse_observation_summary(ch.get("value_json").and_then(Value::as_str));

        let subtitle = if is_bool {
            format!("State: {summary} — toggle to use on Home")
        } else if matches!(dp, 7 | 8) {
            format!("Read-only timer ({summary})")
        } else {
            format!("Read-only ({summary})")
        };

        let row = plain_row(&name, Some(&subtitle));
        if is_bool {
            let sw = gtk::Switch::new();
            sw.set_active(enabled);
            sw.set_valign(gtk::Align::Center);
            let ctx_t = ctx.clone();
            let row_t = row.downgrade();
            let cid_t = cid.clone();
            sw.connect_state_set(move |w, on| {
                w.set_sensitive(false);
                let w_done = w.clone();
                let ctx_done = ctx_t.clone();
                let Some(row_done) = row_t.upgrade() else {
                    return gtk::glib::Propagation::Stop;
                };
                let cid_done = cid_t.clone();
                let kind = if on { "switch" } else { "unknown" };
                spawn_ipc(
                    ctx_t.client.clone(),
                    "channel.verify",
                    Some(ctx_t.home_id.clone()),
                    Some(cid_t.clone()),
                    None,
                    None,
                    None,
                    Some(json!({
                        "channel_id": cid_done,
                        "kind": kind,
                        "lan_verified": on,
                    })),
                    move |res| {
                        w_done.set_sensitive(true);
                        match res {
                            Ok(_) => {
                                w_done.set_state(on);
                                let state = if on { "On" } else { "Off" };
                                let sub = format!("State: {state} — toggle to use on Home");
                                row_done.set_subtitle(&sub);
                                ctx_done.notify(&format!(
                                    "{} {}",
                                    row_done.title(),
                                    if on { "enabled" } else { "disabled" }
                                ));
                            }
                            Err(err) => {
                                show_message_dialog(&w_done, "Could not update switch", &err);
                            }
                        }
                    },
                );
                gtk::glib::Propagation::Stop
            });
            row.add_suffix(&sw);
            row.set_activatable_widget(Some(&sw));
        } else {
            let lock = gtk::Image::from_icon_name("changes-prevent-symbolic");
            lock.set_tooltip_text(Some("Non-switch property stays read-only"));
            lock.add_css_class("dim-label");
            row.add_suffix(&lock);
        }
        list.append(&row);
    }

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(360)
        .child(&list)
        .build();
    body.append(&scroller);

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&body));

    let dialog = adw::Dialog::builder()
        .title(format!("Switches — {device_name}"))
        .content_width(440)
        .child(&toolbar)
        .build();
    let close_btn = action_btn("Done", false);
    let dlg_c = dialog.downgrade();
    close_btn.connect_clicked(move |_| {
        if let Some(dialog) = dlg_c.upgrade() {
            dialog.close();
        }
    });
    header.pack_end(&close_btn);
    let ctx_closed = ctx.clone();
    dialog.connect_closed(move |_| {
        ctx_closed.reload();
    });
    dialog.present(Some(parent));
}

fn enable_next(ctx: UiCtx, mut remaining: Vec<String>, anchor: gtk::Button) {
    let Some(cid) = remaining.pop() else {
        anchor.set_sensitive(true);
        ctx.notify("2-node switches enabled");
        show_message_dialog(
            &anchor,
            "2-Node Preset enabled",
            "DP 1 and DP 2 are verified as Home switches. Close this dialog to refresh.",
        );
        return;
    };
    spawn_ipc(
        ctx.client.clone(),
        "channel.verify",
        Some(ctx.home_id.clone()),
        Some(cid.clone()),
        None,
        None,
        None,
        Some(json!({
            "channel_id": cid,
            "kind": "switch",
            "lan_verified": true,
        })),
        move |res| match res {
            Ok(_) => enable_next(ctx, remaining, anchor),
            Err(err) => {
                anchor.set_sensitive(true);
                show_message_dialog(&anchor, "Preset failed", &err);
            }
        },
    );
}
