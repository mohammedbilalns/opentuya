//! Devices tab: import card, LAN discovery, and enrolled device cards.

use crate::gui_device_row::build_device_row;
use crate::gui_helpers::{
    UiCtx, action_btn, b, empty_row, page_container, plain_row, s, section_group,
    show_message_dialog, spawn_ipc,
};
use crate::gui_import::build_import_group;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};

pub fn build_devices_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();
    vbox.append(&build_import_group(ctx));

    let scan_group = section_group(
        "Local Network",
        Some("Automatically finds and updates LAN IPs for your enrolled devices"),
    );
    let disco_result = gtk::Label::new(Some(
        "Missing IPs are also auto-located on refresh and import.",
    ));
    disco_result.set_wrap(true);
    disco_result.set_xalign(0.0);
    disco_result.add_css_class("dim-label");
    let scan_btn = action_btn("Scan & Update IPs", false);
    let scan_row = plain_row(
        "Wi-Fi Auto-Locate",
        Some("Match Tuya LAN broadcasts and refresh stored IPs"),
    );
    scan_row.add_suffix(&scan_btn);
    scan_group.add(&scan_row);
    scan_group.add(&disco_result);
    let ctx_s = ctx.clone();
    scan_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        btn.set_label("Scanning…");
        let btn_done = btn.clone();
        let lbl_done = disco_result.clone();
        let ctx_done = ctx_s.clone();
        spawn_ipc(
            ctx_s.client.clone(),
            "device.discover",
            Some(ctx_s.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({ "seconds": 5 })),
            move |res| {
                btn_done.set_sensitive(true);
                btn_done.set_label("Scan & Update IPs");
                match res {
                    Ok(resp) => {
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        let list = data
                            .get("devices")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let updated = data
                            .get("updated_count")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let matched = data
                            .get("matched")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if list.is_empty() {
                            lbl_done.set_text("No devices responded to broadcast discovery.");
                        } else {
                            let mut lines = Vec::new();
                            if !matched.is_empty() {
                                lines.push(format!(
                                    "Matched {} enrolled device(s) ({updated} IP/protocol updated):",
                                    matched.len()
                                ));
                                for m in &matched {
                                    let tag = if b(m, "updated") { "updated" } else { "ok" };
                                    lines.push(format!(
                                        "• {} at {} ({}) [{tag}]",
                                        s(m, "name"),
                                        s(m, "addr"),
                                        s(m, "protocol")
                                    ));
                                }
                            }
                            let unmatched: Vec<&Value> =
                                list.iter().filter(|d| !b(d, "enrolled")).collect();
                            if !unmatched.is_empty() {
                                lines.push(
                                    "Unenrolled nearby devices (import TinyTuya devices.json for local keys):"
                                        .to_owned(),
                                );
                                for d in unmatched {
                                    lines.push(format!(
                                        "• {} at {} ({})",
                                        s(d, "masked_vendor_id"),
                                        s(d, "addr"),
                                        s(d, "protocol")
                                    ));
                                }
                            }
                            lbl_done.set_text(&lines.join("\n"));
                            if updated > 0 {
                                ctx_done.notify(&format!("Updated {updated} device IP(s)"));
                                show_message_dialog(
                                    &btn_done,
                                    "Devices updated",
                                    &lines.join("\n"),
                                );
                                ctx_done.reload();
                            }
                        }
                    }
                    Err(err) => show_message_dialog(&btn_done, "Discovery failed", &err),
                }
            },
        );
    });
    vbox.append(&scan_group);

    let dev_group = section_group(
        "Devices",
        Some("Tap Configure Switches to choose which DPs appear on Home."),
    );
    let devices = ctx.arr("devices");
    if devices.is_empty() {
        dev_group.add(&empty_row(
            "No devices yet",
            "Import a TinyTuya export above to add your first device.",
        ));
    } else {
        for dev in devices {
            dev_group.add(&build_device_row(ctx, dev));
        }
    }
    vbox.append(&dev_group);

    scroller
}
