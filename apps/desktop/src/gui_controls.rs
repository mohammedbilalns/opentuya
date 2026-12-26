//! Favourites, Rooms & Controls, and Groups live GTK4 pages.

use crate::gui_helpers::{
    UiCtx, action_btn, b, destructive_btn, empty_row, field_entry, i, page_container,
    parse_bool_observation, s, section_group, show_message_dialog,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

fn channel_switch_row(ctx: &UiCtx, ch: &Value) -> adw::ActionRow {
    let ch_id = s(ch, "id");
    let ch_name = s(ch, "name");
    let room = ch
        .get("room_name")
        .and_then(Value::as_str)
        .unwrap_or("Unassigned");
    let dev_name = s(ch, "device_name");
    let obs = parse_bool_observation(ch.get("value_json").and_then(Value::as_str));
    let rev = i(ch, "revision").and_then(|v| u64::try_from(v).ok());
    let fav = b(ch, "favourite");
    let state_txt = match obs {
        Some(true) => "Confirmed: On",
        Some(false) => "Confirmed: Off",
        None => "Confirmed: Unknown",
    };

    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&ch_name)
        .subtitle(format!("{room} · {dev_name} — {state_txt}"))
        .build();

    let fav_btn = gtk::ToggleButton::with_label(if fav { "★" } else { "☆" });
    fav_btn.set_active(fav);
    fav_btn.set_valign(gtk::Align::Center);
    fav_btn.set_tooltip_text(Some("Toggle favourite"));
    let ctx_f = ctx.clone();
    let cid_f = ch_id.clone();
    fav_btn.connect_toggled(move |btn| {
        let op = if btn.is_active() {
            "favourite.set"
        } else {
            "favourite.remove"
        };
        let res = ctx_f.client.call(
            op,
            Some(&ctx_f.home_id),
            Some(&cid_f),
            None,
            None,
            None,
            None,
        );
        match res {
            Ok(_) => ctx_f.reload(),
            Err(err) => show_message_dialog(btn, "Favourite failed", &err),
        }
    });

    let toggle = gtk::Switch::new();
    toggle.set_valign(gtk::Align::Center);
    toggle.set_active(obs.unwrap_or(false));
    toggle.update_property(&[gtk::accessible::Property::Label(&format!(
        "{ch_name} ({room}) — {state_txt}"
    ))]);
    let ctx_s = ctx.clone();
    let cid_s = ch_id;
    toggle.connect_state_set(move |sw, desired| {
        match ctx_s.client.call(
            "channel.set",
            Some(&ctx_s.home_id),
            Some(&cid_s),
            None,
            Some(desired),
            rev,
            None,
        ) {
            Ok(resp) => {
                let status = s(&resp, "status");
                let msg = s(&resp, "message");
                ctx_s.notify(&format!("{status}: {msg}"));
                ctx_s.reload();
            }
            Err(err) => {
                ctx_s.notify(&err);
                show_message_dialog(sw, "Switch command failed", &err);
            }
        }
        gtk::glib::Propagation::Proceed
    });

    row.add_suffix(&fav_btn);
    row.add_suffix(&toggle);
    row.set_activatable_widget(Some(&toggle));
    row
}

pub fn build_favourites_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();
    let group = section_group(
        "Favourites",
        Some("Verified switch channels starred for this home."),
    );
    let favs: Vec<Value> = ctx
        .arr("channels")
        .into_iter()
        .filter(|c| b(c, "favourite") && s(c, "kind") == "switch" && b(c, "lan_verified"))
        .collect();
    if favs.is_empty() {
        group.add(&empty_row(
            "No favourites yet",
            "Verify a switch channel under Inspector & Profiles, then star it from Controls & Rooms.",
        ));
    } else {
        for ch in &favs {
            group.add(&channel_switch_row(ctx, ch));
        }
    }
    vbox.append(&group);
    scroller
}

pub fn build_rooms_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();

    // Create room bar.
    let add_group = section_group(
        "Rooms",
        Some("Create, rename, or remove rooms without deleting devices."),
    );
    let create_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Add Room")
        .build();
    let name_entry = field_entry("Room name (e.g. Living Room)");
    let create_btn = action_btn("Create", true);
    let ctx_c = ctx.clone();
    let entry_c = name_entry.clone();
    create_btn.connect_clicked(move |btn| {
        let name = entry_c.text().trim().to_owned();
        if name.is_empty() {
            return;
        }
        match ctx_c.client.call(
            "room.create",
            Some(&ctx_c.home_id),
            None,
            None,
            None,
            None,
            Some(json!({ "name": name })),
        ) {
            Ok(_) => {
                ctx_c.notify(&format!("Created room '{name}'"));
                ctx_c.reload();
            }
            Err(err) => show_message_dialog(btn, "Create room failed", &err),
        }
    });
    create_row.add_suffix(&name_entry);
    create_row.add_suffix(&create_btn);
    add_group.add(&create_row);

    let rooms = ctx.arr("rooms");
    if rooms.is_empty() {
        add_group.add(&empty_row(
            "No rooms created",
            "Devices and channels appear under Unassigned until placed in a room.",
        ));
    } else {
        for room in &rooms {
            let rid = s(room, "id");
            let rname = s(room, "name");
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&rname)
                .subtitle(&rid)
                .build();
            let ren_entry = field_entry("New name");
            ren_entry.set_width_chars(14);
            let ren_btn = action_btn("Rename", false);
            let ctx_r = ctx.clone();
            let rid_r = rid.clone();
            let entry_r = ren_entry.clone();
            ren_btn.connect_clicked(move |btn| {
                let new_name = entry_r.text().trim().to_owned();
                if new_name.is_empty() {
                    return;
                }
                match ctx_r.client.call(
                    "room.rename",
                    Some(&ctx_r.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "room_id": rid_r, "name": new_name })),
                ) {
                    Ok(_) => ctx_r.reload(),
                    Err(err) => show_message_dialog(btn, "Rename failed", &err),
                }
            });
            let del_btn = destructive_btn("Remove");
            let ctx_d = ctx.clone();
            let rid_d = rid;
            del_btn.connect_clicked(move |btn| {
                match ctx_d.client.call(
                    "room.remove",
                    Some(&ctx_d.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "room_id": rid_d })),
                ) {
                    Ok(_) => {
                        ctx_d.notify("Room removed; channels moved to Unassigned");
                        ctx_d.reload();
                    }
                    Err(err) => show_message_dialog(btn, "Remove failed", &err),
                }
            });
            row.add_suffix(&ren_entry);
            row.add_suffix(&ren_btn);
            row.add_suffix(&del_btn);
            add_group.add(&row);
        }
    }
    vbox.append(&add_group);

    // Verified switches.
    let sw_group = section_group(
        "Switch Controls",
        Some("Only verified switch channels are writable."),
    );
    let switches: Vec<Value> = ctx
        .arr("channels")
        .into_iter()
        .filter(|c| s(c, "kind") == "switch" && b(c, "lan_verified"))
        .collect();
    if switches.is_empty() {
        sw_group.add(&empty_row(
            "No verified switches yet",
            "Import a device and probe its DPs under Devices & Import, then verify switch DPs under Inspector & Profiles.",
        ));
    } else {
        for ch in &switches {
            sw_group.add(&channel_switch_row(ctx, ch));
        }
    }
    vbox.append(&sw_group);

    // Channel room & label assignment.
    let channels = ctx.arr("channels");
    if !channels.is_empty() {
        let assign_group = section_group("Assign Room & Label", None);
        let room_labels: Vec<String> = std::iter::once("Unassigned".to_owned())
            .chain(rooms.iter().map(|r| s(r, "name")))
            .collect();
        let room_ids: Vec<String> = std::iter::once(String::new())
            .chain(rooms.iter().map(|r| s(r, "id")))
            .collect();
        for ch in &channels {
            let cid = s(ch, "id");
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(s(ch, "name"))
                .subtitle(format!(
                    "{} · dp={}",
                    s(ch, "device_name"),
                    i(ch, "lan_dp").unwrap_or(0)
                ))
                .build();
            let label_entry = field_entry("Label");
            label_entry.set_text(&s(ch, "name"));
            label_entry.set_width_chars(14);
            let refs: Vec<&str> = room_labels.iter().map(String::as_str).collect();
            let dd = gtk::DropDown::from_strings(&refs);
            if let Some(cur) = ch.get("room_id").and_then(Value::as_str)
                && let Some(pos) = room_ids.iter().position(|id| id == cur)
            {
                dd.set_selected(u32::try_from(pos).unwrap_or(0));
            }
            let save_btn = action_btn("Save", false);
            let ctx_a = ctx.clone();
            let ids_a = room_ids.clone();
            let lbl_a = label_entry.clone();
            let dd_a = dd.clone();
            save_btn.connect_clicked(move |btn| {
                let idx = usize::try_from(dd_a.selected()).unwrap_or(0);
                let rid = ids_a.get(idx).cloned().unwrap_or_default();
                match ctx_a.client.call(
                    "channel.assign",
                    Some(&ctx_a.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "channel_id": cid, "room_id": rid, "label": lbl_a.text().as_str() })),
                ) {
                    Ok(_) => ctx_a.reload(),
                    Err(err) => show_message_dialog(btn, "Assign failed", &err),
                }
            });
            row.add_suffix(&label_entry);
            row.add_suffix(&dd);
            row.add_suffix(&save_btn);
            assign_group.add(&row);
        }
        vbox.append(&assign_group);
    }

    scroller
}

pub fn build_groups_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();
    let create_group = section_group(
        "Create Group",
        Some(
            "Select verified switch channels explicitly. Master and unknown properties are excluded from suggestions.",
        ),
    );
    let grp_name = field_entry("Group name (e.g. Evening Lights)");
    let suggest_btn = action_btn("Suggest Safe", false);
    let checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>> = Rc::new(RefCell::new(Vec::new()));
    let top_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("New Group")
        .build();
    top_row.add_suffix(&grp_name);
    top_row.add_suffix(&suggest_btn);
    create_group.add(&top_row);

    let switches: Vec<Value> = ctx
        .arr("channels")
        .into_iter()
        .filter(|c| s(c, "kind") == "switch" && (b(c, "lan_verified") || b(c, "cloud_verified")))
        .collect();
    for ch in &switches {
        let cid = s(ch, "id");
        let chk = gtk::CheckButton::new();
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(s(ch, "name"))
            .subtitle(s(ch, "device_name"))
            .build();
        row.add_prefix(&chk);
        row.set_activatable_widget(Some(&chk));
        create_group.add(&row);
        checks.borrow_mut().push((cid, chk));
    }

    let ctx_sug = ctx.clone();
    let checks_sug = Rc::clone(&checks);
    suggest_btn.connect_clicked(move |btn| {
        match ctx_sug.client.call(
            "group.suggest",
            Some(&ctx_sug.home_id),
            None,
            None,
            None,
            None,
            None,
        ) {
            Ok(resp) => {
                let ids: Vec<String> = resp
                    .get("data")
                    .and_then(|d| d.get("channel_ids"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                for (cid, chk) in checks_sug.borrow().iter() {
                    chk.set_active(ids.contains(cid));
                }
            }
            Err(err) => show_message_dialog(btn, "Suggest failed", &err),
        }
    });

    let save_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Save Selected Channels")
        .build();
    let save_btn = action_btn("Create Group", true);
    let ctx_sv = ctx.clone();
    let checks_sv = Rc::clone(&checks);
    save_btn.connect_clicked(move |btn| {
        let name = grp_name.text().trim().to_owned();
        let chosen: Vec<String> = checks_sv
            .borrow()
            .iter()
            .filter(|(_, c)| c.is_active())
            .map(|(id, _)| id.clone())
            .collect();
        match ctx_sv.client.call(
            "group.create",
            Some(&ctx_sv.home_id),
            None,
            None,
            None,
            None,
            Some(json!({ "name": name, "channel_ids": chosen })),
        ) {
            Ok(_) => {
                ctx_sv.notify(&format!("Created group '{name}'"));
                ctx_sv.reload();
            }
            Err(err) => show_message_dialog(btn, "Create group failed", &err),
        }
    });
    save_row.add_suffix(&save_btn);
    create_group.add(&save_row);
    vbox.append(&create_group);

    let list_group = section_group(
        "Saved Groups",
        Some("Displays confirmed, unavailable, failed, and unknown targets separately."),
    );
    let groups = ctx.arr("groups");
    if groups.is_empty() {
        list_group.add(&empty_row(
            "No groups yet",
            "Create a group above after verifying switch channels.",
        ));
    } else {
        for grp in &groups {
            let gid = s(grp, "id");
            let gname = s(grp, "name");
            let count = grp
                .get("channel_ids")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&gname)
                .subtitle(format!("{count} channel(s) affected"))
                .build();
            let on_btn = action_btn("All On", true);
            let off_btn = action_btn("All Off", false);
            for (btn, val) in [(on_btn.clone(), true), (off_btn.clone(), false)] {
                let ctx_g = ctx.clone();
                let gid_g = gid.clone();
                btn.connect_clicked(move |w| {
                    match ctx_g.client.call(
                        "group.set",
                        Some(&ctx_g.home_id),
                        None,
                        Some(&gid_g),
                        Some(val),
                        None,
                        None,
                    ) {
                        Ok(resp) => {
                            let d = resp.get("data").cloned().unwrap_or(Value::Null);
                            let summary = format!(
                                "confirmed={} unavailable={} failed={} unknown={}",
                                d.get("confirmed")
                                    .and_then(Value::as_array)
                                    .map_or(0, Vec::len),
                                d.get("unavailable")
                                    .and_then(Value::as_array)
                                    .map_or(0, Vec::len),
                                d.get("failed")
                                    .and_then(Value::as_array)
                                    .map_or(0, Vec::len),
                                d.get("unknown")
                                    .and_then(Value::as_array)
                                    .map_or(0, Vec::len),
                            );
                            show_message_dialog(w, "Group result", &summary);
                            ctx_g.reload();
                        }
                        Err(err) => show_message_dialog(w, "Group action failed", &err),
                    }
                });
            }
            row.add_suffix(&on_btn);
            row.add_suffix(&off_btn);
            list_group.add(&row);
        }
    }
    vbox.append(&list_group);
    scroller
}
