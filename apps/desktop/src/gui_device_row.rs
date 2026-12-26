//! Per-device expandable card: switch setup plus hidden maintenance actions.

use crate::gui_device_actions::attach_maintenance_rows;
use crate::gui_helpers::{
    UiCtx, action_btn, b, field_entry, plain_expander, plain_row, s, show_message_dialog, spawn_ipc,
};
use crate::gui_setup::open_configure_switches_dialog;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};

pub fn build_device_row(ctx: &UiCtx, dev: &Value) -> adw::ExpanderRow {
    let did = s(dev, "id");
    let name = s(dev, "name");
    let channels: Vec<Value> = ctx
        .arr("channels")
        .into_iter()
        .filter(|c| s(c, "device_id") == did)
        .collect();
    let host = dev
        .get("host_hint")
        .and_then(Value::as_str)
        .filter(|h| !h.trim().is_empty())
        .unwrap_or("No IP set");
    let subtitle = if channels.is_empty() {
        format!("{host} · Not scanned")
    } else {
        let enabled = channels
            .iter()
            .filter(|c| s(c, "kind") == "switch" && b(c, "lan_verified"))
            .count();
        format!("{enabled} switch(es) on Home · {host}")
    };
    let expander = plain_expander(&name, Some(&subtitle));

    if channels.is_empty() {
        let scan_btn = action_btn("Find Switches", true);
        attach_probe(ctx, &scan_btn, did.clone(), "Find Switches");
        expander.add_suffix(&scan_btn);
    } else {
        let configure_btn = action_btn("Configure Switches", true);
        let ctx_btn = ctx.clone();
        let did_btn = did.clone();
        let name_btn = name.clone();
        configure_btn.connect_clicked(move |btn| {
            open_configure_switches_dialog(btn, &ctx_btn, &did_btn, &name_btn);
        });
        expander.add_suffix(&configure_btn);
    }

    let key_state = if b(dev, "has_key_ref") {
        "key in keyring"
    } else {
        "key missing"
    };
    let protocol = dev
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("auto");
    let identity_row = plain_row(
        "Device details",
        Some(&format!(
            "{} · vendor {} · {} · {}",
            did,
            s(dev, "masked_vendor_id"),
            protocol,
            key_state
        )),
    );
    expander.add_row(&identity_row);

    let ip_entry = field_entry("192.168.1.x");
    ip_entry.set_width_chars(12);
    if let Some(h) = dev.get("host_hint").and_then(Value::as_str) {
        ip_entry.set_text(h);
    }
    let save_ip_btn = action_btn("Save IP", false);
    let ip_row = plain_row("LAN IP address", Some("Used for local Wi-Fi control"));
    ip_row.add_suffix(&ip_entry);
    ip_row.add_suffix(&save_ip_btn);
    let ctx_ip = ctx.clone();
    let did_ip = did.clone();
    let ip_text = ip_entry.clone();
    save_ip_btn.connect_clicked(move |btn| {
        let host_hint = ip_text.text().trim().to_owned();
        if host_hint.is_empty() {
            show_message_dialog(btn, "IP required", "Enter the device LAN IP address.");
            return;
        }
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_ip.clone();
        spawn_ipc(
            ctx_ip.client.clone(),
            "device.update_host",
            Some(ctx_ip.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({ "device_id": did_ip, "host_hint": host_hint })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(_) => {
                        ctx_done.notify("Device IP updated");
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Update IP failed", &err),
                }
            },
        );
    });
    expander.add_row(&ip_row);

    let probe_btn = action_btn("Scan DPs", false);
    attach_probe(ctx, &probe_btn, did.clone(), "Scan DPs");
    let probe_row = plain_row(
        "Refresh data points",
        Some("Read-only scan updates current states"),
    );
    probe_row.add_suffix(&probe_btn);
    expander.add_row(&probe_row);

    attach_maintenance_rows(ctx, &expander, &did);
    expander
}

fn attach_probe(ctx: &UiCtx, btn: &gtk::Button, device_id: String, idle_label: &'static str) {
    let ctx = ctx.clone();
    let btn = btn.clone();
    btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        btn.set_label("Scanning…");
        let btn_done = btn.clone();
        let ctx_done = ctx.clone();
        spawn_ipc(
            ctx.client.clone(),
            "device.probe",
            Some(ctx.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({ "device_id": device_id })),
            move |res| {
                btn_done.set_sensitive(true);
                btn_done.set_label(idle_label);
                match res {
                    Ok(resp) => {
                        let count = resp
                            .get("data")
                            .and_then(|d| d.get("dps"))
                            .and_then(Value::as_array)
                            .map_or(0, Vec::len);
                        ctx_done.notify(&format!("Found {count} data point(s)"));
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Scan failed", &err),
                }
            },
        );
    });
}
