//! Scenes & Automation tab: master enable, quick creator, and expandable saved rows.

use crate::gui_automation_row::build_saved_row;
use crate::gui_helpers::{
    UiCtx, action_btn, b, empty_row, field_entry, page_container, plain_expander, plain_row, s,
    section_group, show_message_dialog, spawn_ipc,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

pub fn build_automation_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();
    vbox.append(&build_master_group(ctx));
    vbox.append(&build_creator_expander(ctx));
    vbox.append(&build_saved_group(ctx));
    scroller
}

fn build_master_group(ctx: &UiCtx) -> adw::PreferencesGroup {
    let group = section_group(
        "Automation Engine",
        Some("Pause everything at once or keep scenes and rules active."),
    );
    let stop_active = b(&ctx.snapshot, "global_automation_stop");
    let row = plain_row(
        "Automations Enabled",
        Some(if stop_active {
            "Stopped — all scene and rule execution is blocked"
        } else {
            "Active — enabled scenes and rules may run"
        }),
    );
    let switch = gtk::Switch::new();
    switch.set_active(!stop_active);
    switch.set_valign(gtk::Align::Center);
    row.add_suffix(&switch);
    row.set_activatable_widget(Some(&switch));
    group.add(&row);

    let ctx_s = ctx.clone();
    switch.connect_state_set(move |sw, enabled| {
        sw.set_sensitive(false);
        let sw_done = sw.clone();
        let ctx_done = ctx_s.clone();
        spawn_ipc(
            ctx_s.client.clone(),
            "automation.global_stop",
            Some(ctx_s.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({ "stopped": !enabled })),
            move |res| {
                match res {
                    Ok(_) => ctx_done.notify(if enabled {
                        "Automations enabled"
                    } else {
                        "All automations stopped"
                    }),
                    Err(err) => show_message_dialog(&sw_done, "Toggle failed", &err),
                }
                ctx_done.reload();
            },
        );
        gtk::glib::Propagation::Stop
    });
    group
}

fn build_creator_expander(ctx: &UiCtx) -> adw::PreferencesGroup {
    let group = section_group(
        "Create Scene or Rule",
        Some("Set targets once, then run on demand."),
    );
    let expander = plain_expander(
        "New Scene or Rule",
        Some("Tap-to-run scene or rule with a trigger"),
    );

    let name_entry = field_entry("Name (e.g. Bedtime Off)");
    let kind_dd = gtk::DropDown::from_strings(&["scene", "rule"]);
    let value_dd = gtk::DropDown::from_strings(&["on", "off"]);
    let definition_row = plain_row("Definition", Some("Name, kind, and target state"));
    definition_row.add_suffix(&name_entry);
    definition_row.add_suffix(&kind_dd);
    definition_row.add_suffix(&value_dd);
    expander.add_row(&definition_row);

    let trigger_dd = gtk::DropDown::from_strings(&[
        "manual",
        "schedule",
        "countdown",
        "sensor",
        "sunrise",
        "sunset",
    ]);
    let spec_entry = field_entry("Trigger JSON (e.g. {\"time\":\"22:30\"})");
    spec_entry.set_text("{}");
    let trigger_row = plain_row("Trigger", Some("Manual or automatic trigger definition"));
    trigger_row.add_suffix(&trigger_dd);
    trigger_row.add_suffix(&spec_entry);
    expander.add_row(&trigger_row);

    let switches: Vec<Value> = ctx
        .arr("channels")
        .into_iter()
        .filter(|c| s(c, "kind") == "switch")
        .collect();
    if switches.is_empty() {
        expander.add_row(&plain_row(
            "No switches ready",
            Some("Enable switches under Devices first."),
        ));
        group.add(&expander);
        return group;
    }

    let checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>> = Rc::new(RefCell::new(Vec::new()));
    for ch in &switches {
        let cid = s(ch, "id");
        let chk = gtk::CheckButton::new();
        let row = plain_row(&s(ch, "name"), Some(&s(ch, "device_name")));
        row.add_prefix(&chk);
        row.set_activatable_widget(Some(&chk));
        expander.add_row(&row);
        checks.borrow_mut().push((cid, chk));
    }

    let save_btn = action_btn("Create", true);
    let save_row = plain_row(
        "Save Automation",
        Some("Appears under Saved Scenes & Rules"),
    );
    save_row.add_suffix(&save_btn);
    expander.add_row(&save_row);

    let ctx_sv = ctx.clone();
    let name_sv = name_entry;
    let kind_sv = kind_dd;
    let value_sv = value_dd;
    let trigger_sv = trigger_dd;
    let spec_sv = spec_entry;
    let checks_sv = Rc::clone(&checks);
    save_btn.connect_clicked(move |btn| {
        let name = name_sv.text().trim().to_owned();
        if name.is_empty() {
            show_message_dialog(btn, "Name required", "Enter a name for the scene or rule.");
            return;
        }
        let channel_ids: Vec<String> = checks_sv
            .borrow()
            .iter()
            .filter(|(_, c)| c.is_active())
            .map(|(id, _)| id.clone())
            .collect();
        if channel_ids.is_empty() {
            show_message_dialog(btn, "Select switches", "Choose at least one target switch.");
            return;
        }
        let kinds = ["scene", "rule"];
        let triggers = [
            "manual",
            "schedule",
            "countdown",
            "sensor",
            "sunrise",
            "sunset",
        ];
        let kind = kinds[usize::try_from(kind_sv.selected()).unwrap_or(0)];
        let trigger_kind = triggers[usize::try_from(trigger_sv.selected()).unwrap_or(0)];
        let value = value_sv.selected() == 0;
        let trigger_spec = spec_sv.text().to_string();
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_sv.clone();
        spawn_ipc(
            ctx_sv.client.clone(),
            "automation.save",
            Some(ctx_sv.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({
                "name": name,
                "kind": kind,
                "trigger_kind": trigger_kind,
                "trigger_spec": trigger_spec,
                "value": value,
                "channel_ids": channel_ids,
            })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(_) => {
                        ctx_done.notify("Automation created");
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Save failed", &err),
                }
            },
        );
    });
    group.add(&expander);
    group
}

fn build_saved_group(ctx: &UiCtx) -> adw::PreferencesGroup {
    let group = section_group(
        "Saved Scenes & Rules",
        Some("Tap a row to preview, dry-run, or view history."),
    );
    let autos = ctx.arr("automations");
    if autos.is_empty() {
        group.add(&empty_row(
            "No scenes or rules",
            "Create one above after adding switches.",
        ));
        return group;
    }
    for auto in &autos {
        group.add(&build_saved_row(ctx, auto));
    }
    group
}
