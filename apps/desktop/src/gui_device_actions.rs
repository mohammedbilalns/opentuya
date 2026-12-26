//! Per-device maintenance rows: key rotation and previewed local removal.

use crate::gui_format::format_removal_summary;
use crate::gui_helpers::{
    UiCtx, action_btn, confirm_dialog, destructive_btn, plain_expander, plain_row,
    show_message_dialog, spawn_ipc,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};

pub(crate) fn attach_maintenance_rows(ctx: &UiCtx, expander: &adw::ExpanderRow, device_id: &str) {
    let did = device_id.to_owned();
    let rot_exp = plain_expander(
        "Rotate Local Key",
        Some("Authorized replacement preserves verified switch identity"),
    );
    let key_entry = gtk::PasswordEntry::new();
    key_entry.set_placeholder_text(Some("New local key"));
    key_entry.set_width_chars(12);
    key_entry.set_valign(gtk::Align::Center);
    let auth_chk = gtk::CheckButton::with_label("Authorized");
    auth_chk.set_valign(gtk::Align::Center);
    let rot_btn = action_btn("Rotate", false);
    let rot_row = plain_row("New Local Key", Some("Check Authorized to confirm"));
    rot_row.add_suffix(&key_entry);
    rot_row.add_suffix(&auth_chk);
    rot_row.add_suffix(&rot_btn);
    let ctx_rot = ctx.clone();
    let did_rot = did.clone();
    let key_rot = key_entry.clone();
    let auth_rot = auth_chk.clone();
    rot_btn.connect_clicked(move |btn| {
        let new_key = key_rot.text().to_string();
        if new_key.trim().is_empty() {
            show_message_dialog(btn, "Key required", "Enter the new local key.");
            return;
        }
        if !auth_rot.is_active() {
            show_message_dialog(
                btn,
                "Authorization required",
                "Check Authorized to confirm this is an authorized replacement.",
            );
            return;
        }
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_rot.clone();
        let key_done = key_rot.clone();
        spawn_ipc(
            ctx_rot.client.clone(),
            "device.key_rotate",
            Some(ctx_rot.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({
                "device_id": did_rot,
                "new_key": new_key,
                "authorized": true,
            })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(_) => {
                        key_done.set_text("");
                        ctx_done.notify("Device key rotated in OS keyring");
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Key rotation failed", &err),
                }
            },
        );
    });
    rot_exp.add_row(&rot_row);
    expander.add_row(&rot_exp);

    let rem_btn = destructive_btn("Remove…");
    let rem_row = plain_row(
        "Remove Device",
        Some("Local removal only; Smart Life pairing stays intact"),
    );
    rem_row.add_suffix(&rem_btn);
    expander.add_row(&rem_row);
    let ctx_rm = ctx.clone();
    let did_rm = did;
    rem_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_prev = ctx_rm.clone();
        let did_prev = did_rm.clone();
        spawn_ipc(
            ctx_rm.client.clone(),
            "device.remove_preview",
            Some(ctx_rm.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({ "device_id": did_prev })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        let body = format_removal_summary(&data);
                        let ctx_cf = ctx_prev.clone();
                        let did_cf = did_prev;
                        let anchor = btn_done.clone();
                        confirm_dialog(
                            &btn_done,
                            "Remove device locally?",
                            &body,
                            "Remove Locally",
                            true,
                            move || {
                                spawn_ipc(
                                    ctx_cf.client.clone(),
                                    "device.remove_confirm",
                                    Some(ctx_cf.home_id.clone()),
                                    None,
                                    None,
                                    None,
                                    None,
                                    Some(json!({ "device_id": did_cf, "confirmed": true })),
                                    move |res| match res {
                                        Ok(_) => {
                                            ctx_cf.notify("Device removed locally");
                                            ctx_cf.reload();
                                        }
                                        Err(err) => {
                                            show_message_dialog(&anchor, "Remove failed", &err);
                                        }
                                    },
                                );
                            },
                        );
                    }
                    Err(err) => {
                        show_message_dialog(&btn_done, "Remove preview failed", &err);
                    }
                }
            },
        );
    });
}
