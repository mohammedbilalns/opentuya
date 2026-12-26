//! Switch group creation settings section.

use crate::gui_helpers::{
    UiCtx, action_btn, b, field_entry, plain_expander, plain_row, s, section_group,
    show_message_dialog, spawn_ipc,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

pub fn build_groups_group(ctx: &UiCtx) -> adw::PreferencesGroup {
    let group = section_group(
        "Switch Groups",
        Some("Control several switches together from Home."),
    );
    let switches: Vec<Value> = ctx
        .arr("channels")
        .into_iter()
        .filter(|c| s(c, "kind") == "switch" && (b(c, "lan_verified") || b(c, "cloud_verified")))
        .collect();
    let create_exp = plain_expander(
        "Create Group",
        Some("Pick switches to turn on or off together"),
    );
    if switches.is_empty() {
        create_exp.add_row(&plain_row(
            "No switches ready",
            Some("Enable switches under Devices first."),
        ));
        group.add(&create_exp);
        return group;
    }

    let name_entry = field_entry("Group name (e.g. Evening Lights)");
    let top_row = plain_row("Group Name", Some("Shown on Home"));
    top_row.add_suffix(&name_entry);
    create_exp.add_row(&top_row);

    let checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>> = Rc::new(RefCell::new(Vec::new()));
    for ch in &switches {
        let cid = s(ch, "id");
        let chk = gtk::CheckButton::new();
        let row = plain_row(&s(ch, "name"), Some(&s(ch, "device_name")));
        row.add_prefix(&chk);
        row.set_activatable_widget(Some(&chk));
        create_exp.add_row(&row);
        checks.borrow_mut().push((cid, chk));
    }

    let sug_btn = action_btn("Suggest Safe", false);
    let sug_row = plain_row(
        "Suggest Switches",
        Some("Pick verified switches that are safe to group"),
    );
    sug_row.add_suffix(&sug_btn);
    create_exp.add_row(&sug_row);

    let ctx_sug = ctx.clone();
    let checks_sug = Rc::clone(&checks);
    sug_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_sug.clone();
        let checks_done = Rc::clone(&checks_sug);
        spawn_ipc(
            ctx_sug.client.clone(),
            "group.suggest",
            Some(ctx_sug.home_id.clone()),
            None,
            None,
            None,
            None,
            None,
            move |res| {
                btn_done.set_sensitive(true);
                match res {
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
                        for (cid, chk) in checks_done.borrow().iter() {
                            chk.set_active(ids.contains(cid));
                        }
                        ctx_done.notify(&format!("Selected {} suggested switch(es)", ids.len()));
                    }
                    Err(err) => show_message_dialog(&btn_done, "Suggest failed", &err),
                }
            },
        );
    });

    let save_btn = action_btn("Create Group", true);
    let save_row = plain_row("Save Group", Some("Quick On/Off buttons appear on Home"));
    save_row.add_suffix(&save_btn);
    create_exp.add_row(&save_row);

    let ctx_sv = ctx.clone();
    let checks_sv = Rc::clone(&checks);
    let name_sv = name_entry.clone();
    save_btn.connect_clicked(move |btn| {
        let name = name_sv.text().trim().to_owned();
        if name.is_empty() {
            show_message_dialog(btn, "Group name required", "Enter a name for the group.");
            return;
        }
        let chosen: Vec<String> = checks_sv
            .borrow()
            .iter()
            .filter(|(_, c)| c.is_active())
            .map(|(id, _)| id.clone())
            .collect();
        if chosen.is_empty() {
            show_message_dialog(
                btn,
                "Select switches",
                "Choose at least one switch for the group.",
            );
            return;
        }
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_sv.clone();
        let created = name.clone();
        spawn_ipc(
            ctx_sv.client.clone(),
            "group.create",
            Some(ctx_sv.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({ "name": name, "channel_ids": chosen })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(_) => {
                        ctx_done.notify(&format!("Created group '{created}'"));
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Create group failed", &err),
                }
            },
        );
    });

    group.add(&create_exp);
    group
}
