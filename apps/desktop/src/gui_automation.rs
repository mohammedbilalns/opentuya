//! Scenes & Automation live GTK4 page (preview, dry run, pause, global stop, history).

use crate::gui_helpers::{
    UiCtx, action_btn, b, empty_row, field_entry, page_container, s, section_group,
    show_message_dialog,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;

pub fn build_automation_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();

    let ctrl_group = section_group(
        "Automation Engine",
        Some("Emergency stop halts all scene and rule execution immediately."),
    );
    let stop_active = b(&ctx.snapshot, "global_automation_stop");
    let stop_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Global Automation Stop")
        .subtitle(if stop_active {
            "STOPPED — all executions blocked"
        } else {
            "Active"
        })
        .build();
    let stop_switch = gtk::Switch::new();
    stop_switch.set_active(stop_active);
    stop_switch.set_valign(gtk::Align::Center);
    let ctx_st = ctx.clone();
    stop_switch.connect_state_set(move |sw, stopped| {
        match ctx_st.client.call(
            "automation.global_stop",
            Some(&ctx_st.home_id),
            None,
            None,
            None,
            None,
            Some(json!({ "stopped": stopped })),
        ) {
            Ok(_) => ctx_st.reload(),
            Err(err) => show_message_dialog(sw, "Stop toggle failed", &err),
        }
        gtk::glib::Propagation::Proceed
    });
    stop_row.add_suffix(&stop_switch);
    ctrl_group.add(&stop_row);
    vbox.append(&ctrl_group);

    // Create scene/rule form.
    let create_group = section_group("New Scene or Rule", None);
    let name_entry = field_entry("Name (e.g. Bedtime Off)");
    let kind_dd = gtk::DropDown::from_strings(&["scene", "rule"]);
    let trigger_dd = gtk::DropDown::from_strings(&[
        "manual",
        "schedule",
        "countdown",
        "sensor",
        "sunrise",
        "sunset",
    ]);
    let val_dd = gtk::DropDown::from_strings(&["on", "off"]);
    let spec_entry = field_entry("Trigger JSON (e.g. {\"time\":\"22:30\"})");
    spec_entry.set_text("{}");
    let row1 = adw::ActionRow::builder()
        .use_markup(false)
        .title("Definition")
        .build();
    row1.add_suffix(&name_entry);
    row1.add_suffix(&kind_dd);
    row1.add_suffix(&val_dd);
    let row2 = adw::ActionRow::builder()
        .use_markup(false)
        .title("Trigger")
        .build();
    row2.add_suffix(&trigger_dd);
    row2.add_suffix(&spec_entry);
    create_group.add(&row1);
    create_group.add(&row2);

    let checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>> = Rc::new(RefCell::new(Vec::new()));
    for ch in ctx.arr("channels") {
        let cid = s(&ch, "id");
        let chk = gtk::CheckButton::new();
        let r = adw::ActionRow::builder()
            .use_markup(false)
            .title(s(&ch, "name"))
            .subtitle(s(&ch, "device_name"))
            .build();
        r.add_prefix(&chk);
        create_group.add(&r);
        checks.borrow_mut().push((cid, chk));
    }
    let save_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Save Automation")
        .build();
    let save_btn = action_btn("Create", true);
    let ctx_sv = ctx.clone();
    save_btn.connect_clicked(move |btn| {
        let kinds = ["scene", "rule"];
        let triggers = [
            "manual",
            "schedule",
            "countdown",
            "sensor",
            "sunrise",
            "sunset",
        ];
        let kind = kinds[usize::try_from(kind_dd.selected()).unwrap_or(0)];
        let trigger = triggers[usize::try_from(trigger_dd.selected()).unwrap_or(0)];
        let value = val_dd.selected() == 0;
        let ids: Vec<String> = checks
            .borrow()
            .iter()
            .filter(|(_, c)| c.is_active())
            .map(|(id, _)| id.clone())
            .collect();
        match ctx_sv.client.call(
            "automation.save",
            Some(&ctx_sv.home_id),
            None,
            None,
            None,
            None,
            Some(json!({
                "name": name_entry.text().as_str(),
                "kind": kind,
                "trigger_kind": trigger,
                "trigger_spec": spec_entry.text().as_str(),
                "value": value,
                "channel_ids": ids,
            })),
        ) {
            Ok(_) => ctx_sv.reload(),
            Err(err) => show_message_dialog(btn, "Save failed", &err),
        }
    });
    save_row.add_suffix(&save_btn);
    create_group.add(&save_row);
    vbox.append(&create_group);

    let list_group = section_group("Saved Scenes & Rules", None);
    let autos = ctx.arr("automations");
    if autos.is_empty() {
        list_group.add(&empty_row(
            "No scenes or rules",
            "Create one above after adding channels.",
        ));
    } else {
        for auto in &autos {
            let aid = s(auto, "id");
            let paused = b(auto, "paused");
            let enabled = b(auto, "enabled");
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(s(auto, "name"))
                .subtitle(format!(
                    "{} · enabled={enabled} · paused={paused}",
                    s(auto, "kind")
                ))
                .build();
            let prev_btn = action_btn("Preview", false);
            let dry_btn = action_btn("Dry Run", false);
            let pause_btn = action_btn(if paused { "Resume" } else { "Pause" }, false);
            let hist_btn = action_btn("History", false);

            let (c1, a1) = (ctx.clone(), aid.clone());
            prev_btn.connect_clicked(move |btn| {
                match c1.client.call(
                    "automation.preview",
                    Some(&c1.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "automation_id": a1 })),
                ) {
                    Ok(resp) => show_message_dialog(
                        btn,
                        "Scene preview",
                        &serde_json::to_string_pretty(resp.get("data").unwrap_or(&resp))
                            .unwrap_or_default(),
                    ),
                    Err(err) => show_message_dialog(btn, "Preview failed", &err),
                }
            });
            let (c2, a2) = (ctx.clone(), aid.clone());
            dry_btn.connect_clicked(move |btn| {
                match c2.client.call(
                    "automation.run",
                    Some(&c2.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "automation_id": a2, "dry_run": true })),
                ) {
                    Ok(resp) => show_message_dialog(
                        btn,
                        "Dry-run result",
                        &serde_json::to_string_pretty(resp.get("data").unwrap_or(&resp))
                            .unwrap_or_default(),
                    ),
                    Err(err) => show_message_dialog(btn, "Dry run failed", &err),
                }
            });
            let (c3, a3) = (ctx.clone(), aid.clone());
            pause_btn.connect_clicked(move |btn| {
                match c3.client.call(
                    "automation.pause",
                    Some(&c3.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "automation_id": a3, "paused": !paused })),
                ) {
                    Ok(_) => c3.reload(),
                    Err(err) => show_message_dialog(btn, "Pause toggle failed", &err),
                }
            });
            let (c4, a4) = (ctx.clone(), aid);
            hist_btn.connect_clicked(move |btn| {
                match c4.client.call(
                    "automation.runs",
                    Some(&c4.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "automation_id": a4 })),
                ) {
                    Ok(resp) => show_message_dialog(
                        btn,
                        "Execution history",
                        &serde_json::to_string_pretty(resp.get("data").unwrap_or(&resp))
                            .unwrap_or_default(),
                    ),
                    Err(err) => show_message_dialog(btn, "History failed", &err),
                }
            });
            row.add_suffix(&prev_btn);
            row.add_suffix(&dry_btn);
            row.add_suffix(&pause_btn);
            row.add_suffix(&hist_btn);
            list_group.add(&row);
        }
    }
    vbox.append(&list_group);
    scroller
}
