//! Devices & TinyTuya import, LAN discovery, probe, key rotation, and local removal page.

use crate::gui_helpers::{
    UiCtx, action_btn, b, destructive_btn, empty_row, field_entry, page_container, s,
    section_group, show_message_dialog,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

pub fn build_devices_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();

    // 1. LAN discovery.
    let disco_group = section_group(
        "LAN Discovery",
        Some("Read-only local broadcast scan (identifiers are masked)."),
    );
    let disco_results = gtk::Label::new(Some("Click Discover to scan the local network."));
    disco_results.set_wrap(true);
    disco_results.set_xalign(0.0);
    let scan_btn = action_btn("Discover (5s)", true);
    let scan_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Scan Local Network")
        .build();
    scan_row.add_suffix(&scan_btn);
    disco_group.add(&scan_row);
    disco_group.add(&disco_results);
    let ctx_s = ctx.clone();
    let res_lbl = disco_results;
    scan_btn.connect_clicked(move |btn| {
        match ctx_s.client.call(
            "device.discover",
            Some(&ctx_s.home_id),
            None,
            None,
            None,
            None,
            Some(json!({ "seconds": 5 })),
        ) {
            Ok(resp) => {
                let list = resp
                    .get("data")
                    .and_then(|d| d.get("devices"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if list.is_empty() {
                    res_lbl.set_text("No devices responded to broadcast discovery.");
                } else {
                    let lines: Vec<String> = list
                        .iter()
                        .map(|d| {
                            format!(
                                "• vendor={} ip={} protocol={}",
                                s(d, "masked_vendor_id"),
                                s(d, "addr"),
                                s(d, "protocol")
                            )
                        })
                        .collect();
                    res_lbl.set_text(&lines.join("\n"));
                }
            }
            Err(err) => show_message_dialog(btn, "Discovery failed", &err),
        }
    });
    vbox.append(&disco_group);

    // 2. TinyTuya devices.json import with masked preview and explicit home selection.
    let imp_group = section_group(
        "Import Devices (TinyTuya devices.json)",
        Some(
            "Preview shows masked IDs only. Local keys are saved to the OS keyring, never SQLite.",
        ),
    );
    let path_entry = field_entry("/path/to/private/devices.json");
    let browse_btn = action_btn("Browse…", false);
    let preview_btn = action_btn("Preview", false);
    let file_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Export File")
        .build();
    file_row.add_suffix(&path_entry);
    file_row.add_suffix(&browse_btn);
    file_row.add_suffix(&preview_btn);
    imp_group.add(&file_row);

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
    let preview_label = gtk::Label::new(Some(
        "Load an export file and click Preview before enrolling.",
    ));
    preview_label.set_wrap(true);
    preview_label.set_xalign(0.0);
    let token_slot: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let confirm_btn = action_btn("Confirm Enroll", true);
    confirm_btn.set_sensitive(false);

    let enroll_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Target Home")
        .build();
    enroll_row.add_suffix(&target_home_dd);
    enroll_row.add_suffix(&confirm_btn);
    imp_group.add(&preview_label);
    imp_group.add(&enroll_row);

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
    let lbl_p = preview_label;
    let tok_p = Rc::clone(&token_slot);
    let cbtn_p = confirm_btn.clone();
    preview_btn.connect_clicked(move |btn| {
        let path = path_entry.text().trim().to_owned();
        if path.is_empty() {
            return;
        }
        match ctx_p.client.call(
            "device.import_preview",
            None,
            None,
            None,
            None,
            None,
            Some(json!({ "path": path })),
        ) {
            Ok(resp) => {
                let d = resp.get("data").cloned().unwrap_or(Value::Null);
                let token = s(&d, "token");
                let entries = d
                    .get("entries")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let issues = d
                    .get("issues")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut lines = vec![format!(
                    "{} valid device(s), {} issue(s):",
                    entries.len(),
                    issues.len()
                )];
                for e in &entries {
                    lines.push(format!(
                        "  • {} vendor={} protocol={}",
                        s(e, "name"),
                        s(e, "masked_vendor_id"),
                        s(e, "protocol")
                    ));
                }
                for iss in &issues {
                    lines.push(format!("  ! [{}] {}", s(iss, "kind"), s(iss, "detail")));
                }
                lbl_p.set_text(&lines.join("\n"));
                *tok_p.borrow_mut() = Some(token);
                cbtn_p.set_sensitive(!entries.is_empty());
            }
            Err(err) => show_message_dialog(btn, "Import preview failed", &err),
        }
    });

    let ctx_e = ctx.clone();
    let tok_e = Rc::clone(&token_slot);
    confirm_btn.connect_clicked(move |btn| {
        let Some(token) = tok_e.borrow_mut().take() else {
            return;
        };
        let idx = usize::try_from(target_home_dd.selected()).unwrap_or(0);
        let Some(home_id) = home_ids.get(idx) else {
            return;
        };
        match ctx_e.client.call(
            "device.import_confirm",
            Some(home_id),
            None,
            None,
            None,
            None,
            Some(json!({ "token": token, "home_id": home_id })),
        ) {
            Ok(resp) => {
                let msg = serde_json::to_string_pretty(resp.get("data").unwrap_or(&resp))
                    .unwrap_or_else(|_| "enrolled".to_owned());
                show_message_dialog(btn, "Enrollment result", &msg);
                ctx_e.reload();
            }
            Err(err) => {
                *tok_e.borrow_mut() = Some(token);
                show_message_dialog(btn, "Enrollment failed", &err);
            }
        }
    });
    vbox.append(&imp_group);

    // 3. Enrolled devices.
    let dev_group = section_group(
        "Enrolled Devices",
        Some("Probe read-only DPs, update IP hints, rotate keys, or remove locally."),
    );
    let devices = ctx.arr("devices");
    if devices.is_empty() {
        dev_group.add(&empty_row(
            "No devices enrolled",
            "Import a TinyTuya export above to add your first device.",
        ));
    } else {
        for dev in &devices {
            let did = s(dev, "id");
            let name = s(dev, "name");
            let sub = format!(
                "vendor={} protocol={} host={} key={}",
                s(dev, "masked_vendor_id"),
                dev.get("protocol")
                    .and_then(Value::as_str)
                    .unwrap_or("auto"),
                dev.get("host_hint")
                    .and_then(Value::as_str)
                    .unwrap_or("unset"),
                if b(dev, "has_key_ref") {
                    "keyring"
                } else {
                    "missing"
                }
            );
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&name)
                .subtitle(&sub)
                .build();

            let ip_entry = field_entry("LAN IP");
            ip_entry.set_width_chars(11);
            if let Some(h) = dev.get("host_hint").and_then(Value::as_str) {
                ip_entry.set_text(h);
            }
            let ip_btn = action_btn("Set IP", false);
            let ctx_i = ctx.clone();
            let did_i = did.clone();
            let ip_e = ip_entry.clone();
            ip_btn.connect_clicked(move |btn| {
                match ctx_i.client.call(
                    "device.update_host",
                    Some(&ctx_i.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "device_id": did_i, "host_hint": ip_e.text().as_str() })),
                ) {
                    Ok(_) => ctx_i.reload(),
                    Err(err) => show_message_dialog(btn, "Update IP failed", &err),
                }
            });

            let probe_btn = action_btn("Probe DPs", true);
            let ctx_pr = ctx.clone();
            let did_pr = did.clone();
            probe_btn.connect_clicked(move |btn| {
                match ctx_pr.client.call(
                    "device.probe",
                    Some(&ctx_pr.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "device_id": did_pr })),
                ) {
                    Ok(resp) => {
                        let pretty =
                            serde_json::to_string_pretty(resp.get("data").unwrap_or(&resp))
                                .unwrap_or_else(|_| "probed".to_owned());
                        show_message_dialog(btn, "Read-only DP snapshot", &pretty);
                        ctx_pr.reload();
                    }
                    Err(err) => show_message_dialog(btn, "Probe failed", &err),
                }
            });

            let rem_btn = destructive_btn("Remove");
            let ctx_rm = ctx.clone();
            let did_rm = did.clone();
            rem_btn.connect_clicked(move |btn| {
                match ctx_rm.client.call(
                    "device.remove_preview",
                    Some(&ctx_rm.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "device_id": did_rm })),
                ) {
                    Ok(prev) => {
                        let body = format!(
                            "{}\n\nVendor/Smart Life pairing is preserved.",
                            serde_json::to_string_pretty(prev.get("data").unwrap_or(&prev))
                                .unwrap_or_default()
                        );
                        let dlg = adw::AlertDialog::builder()
                            .heading("Confirm local removal")
                            .body(&body)
                            .build();
                        dlg.add_response("cancel", "Cancel");
                        dlg.add_response("remove", "Remove Locally");
                        dlg.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
                        let ctx_cf = ctx_rm.clone();
                        let did_cf = did_rm.clone();
                        let anchor = btn.clone();
                        dlg.connect_response(None, move |_, resp| {
                            if resp == "remove" {
                                match ctx_cf.client.call(
                                    "device.remove_confirm",
                                    Some(&ctx_cf.home_id),
                                    None,
                                    None,
                                    None,
                                    None,
                                    Some(json!({ "device_id": did_cf, "confirmed": true })),
                                ) {
                                    Ok(_) => ctx_cf.reload(),
                                    Err(err) => show_message_dialog(&anchor, "Remove failed", &err),
                                }
                            }
                        });
                        dlg.present(Some(btn));
                    }
                    Err(err) => show_message_dialog(btn, "Remove preview failed", &err),
                }
            });

            row.add_suffix(&ip_entry);
            row.add_suffix(&ip_btn);
            row.add_suffix(&probe_btn);
            row.add_suffix(&rem_btn);
            dev_group.add(&row);

            // Key rotation row (masked password entry).
            let rot_row = adw::ActionRow::builder()
                .use_markup(false)
                .title(format!("Rotate key — {name}"))
                .subtitle("Authorized replacement preserves verified channel identity.")
                .build();
            let key_entry = gtk::PasswordEntry::new();
            key_entry.set_placeholder_text(Some("New key"));
            key_entry.set_valign(gtk::Align::Center);
            key_entry.set_width_chars(12);
            let auth_chk = gtk::CheckButton::with_label("Authorized");
            auth_chk.set_valign(gtk::Align::Center);
            let rot_btn = action_btn("Rotate", false);
            let ctx_rt = ctx.clone();
            let did_rt = did;
            let key_rt = key_entry.clone();
            let auth_rt = auth_chk.clone();
            rot_btn.connect_clicked(move |btn| {
                match ctx_rt.client.call(
                    "device.key_rotate",
                    Some(&ctx_rt.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({
                        "device_id": did_rt,
                        "new_key": key_rt.text().as_str(),
                        "authorized": auth_rt.is_active(),
                    })),
                ) {
                    Ok(_) => {
                        key_rt.set_text("");
                        ctx_rt.notify("Device key rotated in OS keyring");
                    }
                    Err(err) => show_message_dialog(btn, "Key rotation failed", &err),
                }
            });
            rot_row.add_suffix(&key_entry);
            rot_row.add_suffix(&auth_chk);
            rot_row.add_suffix(&rot_btn);
            dev_group.add(&rot_row);
        }
    }
    vbox.append(&dev_group);
    scroller
}
