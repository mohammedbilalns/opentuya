//! Room creation, rename/remove, and switch room/label assignment section.

use crate::gui_helpers::{
    UiCtx, action_btn, b, confirm_dialog, destructive_btn, empty_row, field_entry, i,
    plain_expander, plain_row, s, section_group, show_message_dialog, spawn_ipc,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};

pub fn build_rooms_group(ctx: &UiCtx) -> adw::PreferencesGroup {
    let group = section_group(
        "Rooms & Switches",
        Some("Create rooms, then assign switches so Home stays tidy."),
    );

    let name_entry = field_entry("Room name (e.g. Living Room)");
    let create_btn = action_btn("Add", true);
    let create_row = plain_row("Add Room", Some("Create a room to organise switches"));
    create_row.add_suffix(&name_entry);
    create_row.add_suffix(&create_btn);
    let ctx_c = ctx.clone();
    let entry_c = name_entry.clone();
    create_btn.connect_clicked(move |btn| {
        let name = entry_c.text().trim().to_owned();
        if name.is_empty() {
            show_message_dialog(btn, "Room name required", "Enter a name for the room.");
            return;
        }
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_c.clone();
        let created = name.clone();
        spawn_ipc(
            ctx_c.client.clone(),
            "room.create",
            Some(ctx_c.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({ "name": name })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(_) => {
                        ctx_done.notify(&format!("Created room '{created}'"));
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Create room failed", &err),
                }
            },
        );
    });
    group.add(&create_row);

    let rooms = ctx.arr("rooms");
    if rooms.is_empty() {
        group.add(&empty_row(
            "No rooms yet",
            "Add a room above, then assign switches below.",
        ));
    } else {
        for room in &rooms {
            let rid = s(room, "id");
            let rname = s(room, "name");
            let expander = plain_expander(&rname, Some("Room settings"));
            let ren_entry = field_entry("New room name");
            let ren_btn = action_btn("Rename", false);
            let del_btn = destructive_btn("Remove");
            let row = plain_row(
                "Rename or remove",
                Some("Switches move to Unassigned if removed"),
            );
            row.add_suffix(&ren_entry);
            row.add_suffix(&ren_btn);
            row.add_suffix(&del_btn);
            expander.add_row(&row);

            let ctx_r = ctx.clone();
            let rid_r = rid.clone();
            let entry_r = ren_entry.clone();
            ren_btn.connect_clicked(move |btn| {
                let new_name = entry_r.text().trim().to_owned();
                if new_name.is_empty() {
                    show_message_dialog(btn, "Room name required", "Enter a new room name.");
                    return;
                }
                btn.set_sensitive(false);
                let btn_done = btn.clone();
                let ctx_done = ctx_r.clone();
                spawn_ipc(
                    ctx_r.client.clone(),
                    "room.rename",
                    Some(ctx_r.home_id.clone()),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "room_id": rid_r, "name": new_name })),
                    move |res| {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(_) => {
                                ctx_done.notify("Room renamed");
                                ctx_done.reload();
                            }
                            Err(err) => show_message_dialog(&btn_done, "Rename failed", &err),
                        }
                    },
                );
            });

            let ctx_d = ctx.clone();
            let rid_d = rid;
            let room_name = rname.clone();
            del_btn.connect_clicked(move |btn| {
                let body =
                    format!("Switches in '{room_name}' move to Unassigned. Devices stay enrolled.");
                let ctx_cf = ctx_d.clone();
                let rid_cf = rid_d.clone();
                let anchor = btn.clone();
                confirm_dialog(btn, "Remove room?", &body, "Remove", true, move || {
                    let ctx_spawn = ctx_cf.clone();
                    spawn_ipc(
                        ctx_spawn.client.clone(),
                        "room.remove",
                        Some(ctx_spawn.home_id.clone()),
                        None,
                        None,
                        None,
                        None,
                        Some(json!({ "room_id": rid_cf })),
                        move |res| match res {
                            Ok(_) => {
                                ctx_spawn.notify("Room removed; switches moved to Unassigned");
                                ctx_spawn.reload();
                            }
                            Err(err) => {
                                show_message_dialog(&anchor, "Remove room failed", &err);
                            }
                        },
                    );
                });
            });
            group.add(&expander);
        }
    }

    let switches: Vec<Value> = ctx
        .arr("channels")
        .into_iter()
        .filter(|c| s(c, "kind") == "switch" && b(c, "lan_verified"))
        .collect();
    if !switches.is_empty() {
        let assign_exp = plain_expander(
            "Assign Rooms & Labels",
            Some("Rename switches and pick their room"),
        );
        let room_labels: Vec<String> = std::iter::once("Unassigned".to_owned())
            .chain(rooms.iter().map(|r| s(r, "name")))
            .collect();
        let room_ids: Vec<String> = std::iter::once(String::new())
            .chain(rooms.iter().map(|r| s(r, "id")))
            .collect();
        for ch in &switches {
            let cid = s(ch, "id");
            let row = plain_row(
                &s(ch, "name"),
                Some(&format!(
                    "{} · DP {}",
                    s(ch, "device_name"),
                    i(ch, "lan_dp").unwrap_or(0)
                )),
            );
            let label_entry = field_entry("Label");
            label_entry.set_text(&s(ch, "name"));
            label_entry.set_width_chars(12);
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
            let cid_a = cid;
            save_btn.connect_clicked(move |btn| {
                let idx = usize::try_from(dd_a.selected()).unwrap_or(0);
                let rid = ids_a.get(idx).cloned().unwrap_or_default();
                let label = lbl_a.text().trim().to_owned();
                if label.is_empty() {
                    show_message_dialog(btn, "Label required", "Enter a switch label.");
                    return;
                }
                btn.set_sensitive(false);
                let btn_done = btn.clone();
                let ctx_done = ctx_a.clone();
                spawn_ipc(
                    ctx_a.client.clone(),
                    "channel.assign",
                    Some(ctx_a.home_id.clone()),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({
                        "channel_id": cid_a,
                        "room_id": rid,
                        "label": label,
                    })),
                    move |res| {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(_) => {
                                ctx_done.notify("Switch updated");
                                ctx_done.reload();
                            }
                            Err(err) => show_message_dialog(&btn_done, "Assign failed", &err),
                        }
                    },
                );
            });
            row.add_suffix(&label_entry);
            row.add_suffix(&dd);
            row.add_suffix(&save_btn);
            assign_exp.add_row(&row);
        }
        group.add(&assign_exp);
    }

    group
}
