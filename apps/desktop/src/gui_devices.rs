//! Devices tab: import card, LAN discovery, and enrolled device cards.

use crate::gui_device_row::build_device_row;
use crate::gui_helpers::{
    UiCtx, action_btn, empty_row, page_container, plain_expander, plain_row, s, section_group,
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
        Some("Read-only discovery for nearby Tuya devices"),
    );
    let scan_exp = plain_expander(
        "Scan Local Network",
        Some("Read-only broadcast scan (identifiers masked)"),
    );
    let disco_result = gtk::Label::new(Some("No scan run yet."));
    disco_result.set_wrap(true);
    disco_result.set_xalign(0.0);
    let scan_btn = action_btn("Scan (5s)", false);
    let scan_row = plain_row("Wi-Fi Discovery", Some("Find Tuya devices on this network"));
    scan_row.add_suffix(&scan_btn);
    scan_exp.add_row(&scan_row);
    scan_exp.add_row(&disco_result);
    let ctx_s = ctx.clone();
    scan_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        btn.set_label("Scanning…");
        let btn_done = btn.clone();
        let lbl_done = disco_result.clone();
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
                btn_done.set_label("Scan (5s)");
                match res {
                    Ok(resp) => {
                        let list = resp
                            .get("data")
                            .and_then(|d| d.get("devices"))
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if list.is_empty() {
                            lbl_done.set_text("No devices responded to broadcast discovery.");
                        } else {
                            let lines: Vec<String> = list
                                .iter()
                                .map(|d| {
                                    format!(
                                        "• {} at {} ({})",
                                        s(d, "masked_vendor_id"),
                                        s(d, "addr"),
                                        s(d, "protocol")
                                    )
                                })
                                .collect();
                            lbl_done.set_text(&lines.join("\n"));
                        }
                    }
                    Err(err) => show_message_dialog(&btn_done, "Discovery failed", &err),
                }
            },
        );
    });
    scan_group.add(&scan_exp);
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
        for dev in &devices {
            dev_group.add(&build_device_row(ctx, dev));
        }
    }
    vbox.append(&dev_group);

    scroller
}
