//! Smart Life-style Home tab: room filter chips, quick scenes, switch card grid, and groups.

use crate::gui_format::format_group_summary;
use crate::gui_helpers::{
    UiCtx, action_btn, b, page_container, plain_row, s, section_group, show_message_dialog,
    spawn_ipc,
};
use crate::gui_switch_tile::build_switch_tile;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::collections::HashSet;

pub fn build_home_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();

    let switches: Vec<Value> = ctx
        .arr("channels")
        .into_iter()
        .filter(|c| s(c, "kind") == "switch" && b(c, "lan_verified"))
        .collect();

    if switches.is_empty() {
        let devices = ctx.arr("devices");
        let channels = ctx.arr("channels");
        let (title, desc, btn_lbl, tab) = if devices.is_empty() {
            (
                "Add your first device",
                "Import your TinyTuya devices.json export to control switches locally over Wi-Fi.",
                "Add Device",
                "devices",
            )
        } else if channels.is_empty() {
            (
                "Probe your device to find switches",
                "Open Devices and click Configure Switches to scan your module's DPs.",
                "Open Devices",
                "devices",
            )
        } else {
            (
                "Enable your switches",
                "Your device DPs are discovered. Open Devices and toggle on the switches you want on Home.",
                "Configure Switches",
                "devices",
            )
        };
        let cta = action_btn(btn_lbl, true);
        let ctx_go = ctx.clone();
        cta.connect_clicked(move |_| ctx_go.go_tab(tab));
        let status = adw::StatusPage::builder()
            .icon_name("go-home-symbolic")
            .title(title)
            .description(desc)
            .child(&cta)
            .build();
        vbox.append(&status);
        return scroller;
    }

    // Room filter pills.
    let filter_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let mut filters: Vec<(String, String)> = vec![
        ("all".to_owned(), "All".to_owned()),
        ("fav".to_owned(), "Favourites".to_owned()),
    ];
    let mut seen_rooms = HashSet::new();
    for room in ctx.arr("rooms") {
        let rid = s(&room, "id");
        if seen_rooms.insert(rid.clone()) {
            filters.push((format!("room:{rid}"), s(&room, "name")));
        }
    }
    if switches
        .iter()
        .any(|c| c.get("room_id").is_none_or(Value::is_null))
    {
        filters.push(("unassigned".to_owned(), "Unassigned".to_owned()));
    }
    let mut active_filter = ctx.room_filter.borrow().clone();
    if !filters.iter().any(|(key, _)| key == &active_filter) {
        active_filter = "all".to_owned();
        *ctx.room_filter.borrow_mut() = active_filter.clone();
    }
    let mut anchor_chip: Option<gtk::ToggleButton> = None;
    for (key, label) in &filters {
        let chip = gtk::ToggleButton::with_label(label);
        chip.add_css_class("pill");
        if let Some(anchor) = &anchor_chip {
            chip.set_group(Some(anchor));
        } else {
            anchor_chip = Some(chip.clone());
        }
        chip.set_active(active_filter == *key);
        let ctx_c = ctx.clone();
        let k = key.clone();
        chip.connect_toggled(move |btn| {
            if btn.is_active() && *ctx_c.room_filter.borrow() != k {
                *ctx_c.room_filter.borrow_mut() = k.clone();
                ctx_c.reload();
            }
        });
        filter_bar.append(&chip);
    }
    let chip_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&filter_bar)
        .build();
    vbox.append(&chip_scroll);

    // Quick Scenes strip (Tap-to-Run).
    let scenes: Vec<Value> = ctx
        .arr("automations")
        .into_iter()
        .filter(|a| s(a, "kind") == "scene" && b(a, "enabled") && !b(a, "paused"))
        .collect();
    if !scenes.is_empty() {
        let scene_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        for sc in &scenes {
            let sid = s(sc, "id");
            let btn = action_btn(&format!("Preview {}", s(sc, "name")), false);
            btn.add_css_class("pill");
            btn.set_tooltip_text(Some("Preview saved scene actions (dry run)"));
            let ctx_sc = ctx.clone();
            btn.connect_clicked(move |w| {
                let w_done = w.clone();
                spawn_ipc(
                    ctx_sc.client.clone(),
                    "automation.run",
                    Some(ctx_sc.home_id.clone()),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "automation_id": sid, "dry_run": true })),
                    move |res| match res {
                        Ok(resp) => {
                            let detail = resp
                                .get("data")
                                .map(|d| s(d, "detail"))
                                .unwrap_or_else(|| "Dry run complete".to_owned());
                            show_message_dialog(&w_done, "Scene dry run", &detail);
                        }
                        Err(err) => show_message_dialog(&w_done, "Scene failed", &err),
                    },
                );
            });
            scene_box.append(&btn);
        }
        let scene_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(&scene_box)
            .build();
        vbox.append(&scene_scroll);
    }

    // Filtered switch tile grid.
    let visible: Vec<&Value> = switches
        .iter()
        .filter(|c| match active_filter.as_str() {
            "fav" => b(c, "favourite"),
            "unassigned" => c.get("room_id").is_none_or(Value::is_null),
            other if other.starts_with("room:") => {
                c.get("room_id").and_then(Value::as_str) == Some(&other[5..])
            }
            _ => true,
        })
        .collect();

    if visible.is_empty() {
        let group = section_group("Switches", None);
        group.add(&plain_row(
            "No switches in this view",
            Some("Star a switch to see it in Favourites, or assign rooms in Settings."),
        ));
        vbox.append(&group);
    } else {
        let flow = gtk::FlowBox::new();
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_homogeneous(true);
        flow.set_column_spacing(12);
        flow.set_row_spacing(12);
        flow.set_min_children_per_line(1);
        flow.set_max_children_per_line(3);
        for ch in visible {
            flow.insert(&build_switch_tile(ctx, ch), -1);
        }
        vbox.append(&flow);
    }

    // Quick groups.
    let groups = ctx.arr("groups");
    if !groups.is_empty() {
        let grp_section = section_group("Groups", None);
        for grp in &groups {
            let gid = s(grp, "id");
            let count = grp
                .get("channel_ids")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let row = plain_row(&s(grp, "name"), Some(&format!("{count} switch(es)")));
            let on_btn = action_btn("On", true);
            let off_btn = action_btn("Off", false);
            for (btn, val) in [(on_btn.clone(), true), (off_btn.clone(), false)] {
                let ctx_g = ctx.clone();
                let gid_g = gid.clone();
                btn.connect_clicked(move |w| {
                    w.set_sensitive(false);
                    let w_done = w.clone();
                    let ctx_done = ctx_g.clone();
                    spawn_ipc(
                        ctx_g.client.clone(),
                        "group.set",
                        Some(ctx_g.home_id.clone()),
                        None,
                        Some(gid_g.clone()),
                        Some(val),
                        None,
                        None,
                        move |res| {
                            w_done.set_sensitive(true);
                            match res {
                                Ok(resp) => {
                                    let d = resp.get("data").cloned().unwrap_or(Value::Null);
                                    show_message_dialog(
                                        &w_done,
                                        "Group result",
                                        &format_group_summary(&d),
                                    );
                                    ctx_done.reload();
                                }
                                Err(err) => show_message_dialog(&w_done, "Group failed", &err),
                            }
                        },
                    );
                });
            }
            row.add_suffix(&on_btn);
            row.add_suffix(&off_btn);
            grp_section.add(&row);
        }
        vbox.append(&grp_section);
    }

    scroller
}
