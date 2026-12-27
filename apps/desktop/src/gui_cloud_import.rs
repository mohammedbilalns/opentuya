//! Optional Tuya Cloud OpenAPI device fetch expander wired into the Add Device preview flow.

use crate::gui_helpers::{
    UiCtx, action_btn, empty_row, field_entry, plain_expander, plain_row, s, show_message_dialog,
    spawn_ipc,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

const REGIONS: &[(&str, &str)] = &[
    ("IN", "India (IN)"),
    ("EU", "Europe (EU)"),
    ("EU-W", "Europe West (WEAZ)"),
    ("US", "US West (US)"),
    ("US-E", "US East (UEAZ)"),
    ("CN", "China (CN)"),
    ("SG", "Singapore (SG)"),
];

/// Shared preview widgets populated by either `devices.json` or Tuya Cloud fetch.
pub struct ImportPreviewTarget {
    pub preview_label: gtk::Label,
    pub token_slot: Rc<RefCell<Option<String>>>,
    pub confirm_btn: gtk::Button,
    pub enroll_row: adw::ActionRow,
}

pub fn build_cloud_fetch_expander(ctx: &UiCtx, target: ImportPreviewTarget) -> adw::ExpanderRow {
    let expander = plain_expander(
        "Fetch from Tuya Cloud (Optional)",
        Some("Retrieve devices and local keys directly without TinyTuya"),
    );
    if !ctx.has_feature("cloud") {
        expander.add_row(&empty_row(
            "Cloud feature not enabled in tuyad",
            "Rebuild tuyad with --features cloud, or import TinyTuya devices.json above.",
        ));
        return expander;
    }

    let region_labels: Vec<&str> = REGIONS.iter().map(|(_, label)| *label).collect();
    let region_dd = gtk::DropDown::from_strings(&region_labels);
    region_dd.set_valign(gtk::Align::Center);
    let region_row = plain_row("Data Center", Some("Match your Tuya IoT project region"));
    region_row.add_suffix(&region_dd);
    expander.add_row(&region_row);

    let client_id_entry = field_entry("Access ID / Client ID");
    client_id_entry.set_width_chars(22);
    let id_row = plain_row("Client ID", Some("Used once in memory, never saved"));
    id_row.add_suffix(&client_id_entry);
    expander.add_row(&id_row);

    let secret_entry = gtk::PasswordEntry::new();
    secret_entry.set_show_peek_icon(true);
    secret_entry.set_placeholder_text(Some("Access Secret"));
    secret_entry.set_valign(gtk::Align::Center);
    let sec_row = plain_row("Client Secret", Some("Used once in memory, never saved"));
    sec_row.add_suffix(&secret_entry);
    expander.add_row(&sec_row);

    let dev_entry = field_entry("Virtual Device ID or UID");
    dev_entry.set_width_chars(22);
    dev_entry.set_tooltip_text(Some(
        "Smart Life → device → Device Information → Virtual ID",
    ));
    let fetch_btn = action_btn("Fetch Devices", true);
    let dev_row = plain_row(
        "Any Device ID",
        Some("Used to resolve your Smart Life account UID"),
    );
    dev_row.add_suffix(&dev_entry);
    dev_row.add_suffix(&fetch_btn);
    expander.add_row(&dev_row);

    let ctx_f = ctx.clone();
    fetch_btn.connect_clicked(move |btn| {
        let client_id = client_id_entry.text().trim().to_owned();
        let client_secret = secret_entry.text().trim().to_owned();
        let device_id = dev_entry.text().trim().to_owned();
        if client_id.is_empty() || client_secret.is_empty() || device_id.is_empty() {
            show_message_dialog(
                btn,
                "Missing details",
                "Enter your Tuya IoT Client ID, Client Secret, and one Smart Life Device ID.",
            );
            return;
        }
        let idx = usize::try_from(region_dd.selected()).unwrap_or(0);
        let region = REGIONS.get(idx).map_or("IN", |(code, _)| *code).to_owned();
        btn.set_sensitive(false);
        btn.set_label("Fetching…");
        let btn_done = btn.clone();
        let secret_done = secret_entry.clone();
        let lbl_done = target.preview_label.clone();
        let tok_done = Rc::clone(&target.token_slot);
        let cbtn_done = target.confirm_btn.clone();
        let enroll_done = target.enroll_row.clone();
        spawn_ipc(
            ctx_f.client.clone(),
            "cloud.fetch_preview",
            None,
            None,
            None,
            None,
            None,
            Some(json!({
                "region": region,
                "client_id": client_id,
                "client_secret": client_secret,
                "device_id": device_id,
            })),
            move |res| {
                btn_done.set_sensitive(true);
                btn_done.set_label("Fetch Devices");
                match res {
                    Ok(resp) => {
                        secret_done.set_text("");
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
                            "{} device(s) fetched from Tuya Cloud, {} issue(s):",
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
                            lbl_done.set_text("No devices found for this account.");
                        } else {
                            lbl_done.set_text(&lines.join("\n"));
                        }
                        lbl_done.set_visible(true);
                        *tok_done.borrow_mut() = Some(token);
                        cbtn_done.set_sensitive(!entries.is_empty());
                        enroll_done.set_visible(!entries.is_empty());
                    }
                    Err(err) => show_message_dialog(&btn_done, "Cloud fetch failed", &err),
                }
            },
        );
    });

    expander
}
