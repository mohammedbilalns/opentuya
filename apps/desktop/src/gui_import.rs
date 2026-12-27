//! TinyTuya devices.json preview and enrollment card for the Devices tab.

use crate::gui_cloud_import::{ImportPreviewTarget, build_cloud_fetch_expander};
use crate::gui_helpers::{
    UiCtx, action_btn, field_entry, i, plain_row, s, section_group, show_message_dialog, spawn_ipc,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

pub fn build_import_group(ctx: &UiCtx) -> adw::PreferencesGroup {
    let group = section_group(
        "Add Device",
        Some(
            "Import your TinyTuya devices.json export. Local keys go to the OS keyring, never SQLite.",
        ),
    );

    let path_entry = field_entry("/path/to/private/devices.json");
    let browse_btn = action_btn("Browse…", false);
    let preview_btn = action_btn("Preview", false);
    let file_row = plain_row("TinyTuya Export", Some("Choose devices.json from TinyTuya"));
    file_row.add_suffix(&path_entry);
    file_row.add_suffix(&browse_btn);
    file_row.add_suffix(&preview_btn);
    group.add(&file_row);

    let preview_label = gtk::Label::new(None);
    preview_label.set_wrap(true);
    preview_label.set_xalign(0.0);
    preview_label.set_visible(false);
    group.add(&preview_label);

    let homes = ctx.arr("homes");
    let home_labels: Vec<String> = homes
        .iter()
        .map(|h| format!("{} ({})", s(h, "name"), s(h, "id")))
        .collect();
    let home_ids: Vec<String> = homes.iter().map(|h| s(h, "id")).collect();
    let hrefs: Vec<&str> = home_labels.iter().map(String::as_str).collect();
    let target_home_dd = gtk::DropDown::from_strings(&hrefs);
    if let Some(pos) = home_ids.iter().position(|id| id == &ctx.home_id) {
        target_home_dd.set_selected(u32::try_from(pos).unwrap_or(0));
    }
    let token_slot: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let confirm_btn = action_btn("Enroll Devices", true);
    confirm_btn.set_sensitive(false);
    let enroll_row = plain_row(
        "Target Home",
        Some("Choose where to enroll the imported devices"),
    );
    enroll_row.add_suffix(&target_home_dd);
    enroll_row.add_suffix(&confirm_btn);
    enroll_row.set_visible(false);
    group.add(&build_cloud_fetch_expander(
        ctx,
        ImportPreviewTarget {
            preview_label: preview_label.clone(),
            token_slot: Rc::clone(&token_slot),
            confirm_btn: confirm_btn.clone(),
            enroll_row: enroll_row.clone(),
        },
    ));
    group.add(&enroll_row);

    let path_for_browse = path_entry.clone();
    browse_btn.connect_clicked(move |btn| {
        let dialog = gtk::FileDialog::builder()
            .title("Select TinyTuya devices.json")
            .build();
        let entry_c = path_for_browse.clone();
        let parent = btn.root().and_then(|r| r.downcast::<gtk::Window>().ok());
        dialog.open(parent.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                entry_c.set_text(&path.display().to_string());
            }
        });
    });

    let ctx_p = ctx.clone();
    let path_p = path_entry.clone();
    let lbl_p = preview_label.clone();
    let tok_p = Rc::clone(&token_slot);
    let cbtn_p = confirm_btn.clone();
    let enroll_p = enroll_row.clone();
    preview_btn.connect_clicked(move |btn| {
        let path = path_p.text().trim().to_owned();
        if path.is_empty() {
            show_message_dialog(
                btn,
                "Choose a file",
                "Pick a TinyTuya devices.json export first.",
            );
            return;
        }
        btn.set_sensitive(false);
        btn.set_label("Loading…");
        let btn_done = btn.clone();
        let lbl_done = lbl_p.clone();
        let tok_done = Rc::clone(&tok_p);
        let cbtn_done = cbtn_p.clone();
        let enroll_done = enroll_p.clone();
        spawn_ipc(
            ctx_p.client.clone(),
            "device.import_preview",
            None,
            None,
            None,
            None,
            None,
            Some(json!({ "path": path })),
            move |res| {
                btn_done.set_sensitive(true);
                btn_done.set_label("Preview");
                match res {
                    Ok(resp) => {
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        let token = s(&data, "token");
                        let entries = data
                            .get("entries")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let issues = data
                            .get("issues")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let mut lines = vec![format!(
                            "{} device(s) ready, {} issue(s):",
                            entries.len(),
                            issues.len()
                        )];
                        for e in &entries {
                            lines.push(format!(
                                "• {} — {} · {}",
                                s(e, "name"),
                                s(e, "masked_vendor_id"),
                                s(e, "protocol")
                            ));
                        }
                        for issue in &issues {
                            lines.push(format!("! [{}] {}", s(issue, "kind"), s(issue, "detail")));
                        }
                        if entries.is_empty() && issues.is_empty() {
                            lbl_done.set_text("No devices found in this export.");
                        } else {
                            lbl_done.set_text(&lines.join("\n"));
                        }
                        lbl_done.set_visible(true);
                        *tok_done.borrow_mut() = Some(token);
                        cbtn_done.set_sensitive(!entries.is_empty());
                        enroll_done.set_visible(!entries.is_empty());
                    }
                    Err(err) => show_message_dialog(&btn_done, "Import preview failed", &err),
                }
            },
        );
    });

    let ctx_e = ctx.clone();
    let tok_e = Rc::clone(&token_slot);
    let dd_e = target_home_dd.clone();
    let ids_e = home_ids;
    confirm_btn.connect_clicked(move |btn| {
        let Some(token) = tok_e.borrow_mut().take() else {
            return;
        };
        let idx = usize::try_from(dd_e.selected()).unwrap_or(0);
        let Some(home_id) = ids_e.get(idx).cloned() else {
            *tok_e.borrow_mut() = Some(token);
            return;
        };
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_e.clone();
        let tok_restore = Rc::clone(&tok_e);
        let restore_token = token.clone();
        spawn_ipc(
            ctx_e.client.clone(),
            "device.import_confirm",
            Some(home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({ "token": token, "home_id": home_id })),
            move |res| match res {
                Ok(resp) => {
                    let data = resp.get("data").cloned().unwrap_or(Value::Null);
                    let outcomes = data
                        .get("outcomes")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let enrolled = outcomes
                        .iter()
                        .filter(|o| s(o, "status") == "enrolled")
                        .count();
                    let already = outcomes
                        .iter()
                        .filter(|o| s(o, "status") == "already_enrolled")
                        .count();
                    let conflicts = outcomes
                        .iter()
                        .filter(|o| s(o, "status") == "key_change_detected")
                        .count();
                    let skipped = i(&data, "skipped_issues").unwrap_or(0);
                    let auto_located = i(&data, "auto_located").unwrap_or(0);
                    let mut summary = format!(
                        "Enrolled: {enrolled}\nAlready enrolled: {already}\nKey conflicts: {conflicts}\nSkipped issues: {skipped}"
                    );
                    if auto_located > 0 {
                        summary.push_str(&format!("\nAuto-located on LAN: {auto_located}"));
                    }
                    show_message_dialog(&btn_done, "Import complete", &summary);
                    ctx_done.reload();
                }
                Err(err) => {
                    *tok_restore.borrow_mut() = Some(restore_token);
                    btn_done.set_sensitive(true);
                    show_message_dialog(&btn_done, "Enrollment failed", &err);
                }
            },
        );
    });

    group
}
