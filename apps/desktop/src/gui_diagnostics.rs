//! Advanced diagnostics, channel verification, and TOML profile inspection expanders.

use crate::gui_helpers::{
    UiCtx, action_btn, b, empty_row, i, plain_expander, plain_row, s, show_message_dialog,
    spawn_ipc,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};

pub fn build_diagnostics_expanders(ctx: &UiCtx) -> Vec<adw::ExpanderRow> {
    vec![
        build_device_diagnostics(ctx),
        build_channel_verification(ctx),
        build_profile_inspector(ctx),
    ]
}

fn build_device_diagnostics(ctx: &UiCtx) -> adw::ExpanderRow {
    let expander = plain_expander(
        "Device Diagnostics",
        Some("Masked identifiers, protocol, and keyring status"),
    );
    let devices = ctx.arr("devices");
    if devices.is_empty() {
        expander.add_row(&empty_row(
            "No enrolled devices",
            "Import and probe a device first.",
        ));
        return expander;
    }
    for dev in &devices {
        let protocol = dev
            .get("protocol")
            .and_then(Value::as_str)
            .unwrap_or("auto");
        expander.add_row(&plain_row(
            &s(dev, "name"),
            Some(&format!(
                "id={} · vendor={} · protocol={} · key_in_keyring={}",
                s(dev, "id"),
                s(dev, "masked_vendor_id"),
                protocol,
                b(dev, "has_key_ref")
            )),
        ));
    }
    expander
}

fn build_channel_verification(ctx: &UiCtx) -> adw::ExpanderRow {
    let expander = plain_expander(
        "Channel & DP Verification",
        Some("Verify each data point mapping; unknown properties stay read-only"),
    );
    let channels = ctx.arr("channels");
    if channels.is_empty() {
        expander.add_row(&empty_row(
            "No properties probed yet",
            "Use Find Switches or Scan DPs under Devices.",
        ));
        return expander;
    }
    let kinds = ["unknown", "switch", "master_switch", "meter"];
    for ch in &channels {
        let cid = s(ch, "id");
        let cur_kind = s(ch, "kind");
        let row = plain_row(
            &format!("{} ({})", s(ch, "name"), s(ch, "device_name")),
            Some(&format!(
                "dp={} · lan_verified={} · cloud_verified={}",
                i(ch, "lan_dp").unwrap_or(0),
                b(ch, "lan_verified"),
                b(ch, "cloud_verified")
            )),
        );
        let kind_dd = gtk::DropDown::from_strings(&kinds);
        if let Some(pos) = kinds.iter().position(|k| *k == cur_kind) {
            kind_dd.set_selected(u32::try_from(pos).unwrap_or(0));
        }
        let lan_chk = gtk::CheckButton::with_label("LAN");
        lan_chk.set_active(b(ch, "lan_verified"));
        let cloud_chk = gtk::CheckButton::with_label("Cloud");
        cloud_chk.set_active(b(ch, "cloud_verified"));
        let save_btn = action_btn("Save", true);
        row.add_suffix(&kind_dd);
        row.add_suffix(&lan_chk);
        row.add_suffix(&cloud_chk);
        row.add_suffix(&save_btn);
        expander.add_row(&row);

        let ctx_v = ctx.clone();
        let kind_v = kind_dd.clone();
        let lan_v = lan_chk.clone();
        let cloud_v = cloud_chk.clone();
        let cid_v = cid;
        save_btn.connect_clicked(move |btn| {
            let kind = kinds[usize::try_from(kind_v.selected()).unwrap_or(0)];
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let ctx_done = ctx_v.clone();
            spawn_ipc(
                ctx_v.client.clone(),
                "channel.verify",
                Some(ctx_v.home_id.clone()),
                Some(cid_v.clone()),
                None,
                None,
                None,
                Some(json!({
                    "channel_id": cid_v,
                    "kind": kind,
                    "lan_verified": lan_v.is_active(),
                    "cloud_verified": cloud_v.is_active(),
                })),
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(_) => {
                            ctx_done.notify("Channel mapping verified");
                            ctx_done.reload();
                        }
                        Err(err) => show_message_dialog(&btn_done, "Verify failed", &err),
                    }
                },
            );
        });
    }
    expander
}

fn build_profile_inspector(ctx: &UiCtx) -> adw::ExpanderRow {
    let expander = plain_expander(
        "TOML Profile Inspector",
        Some("Validate and inspect a device profile read-only"),
    );
    let view = gtk::TextView::new();
    view.set_size_request(-1, 120);
    view.set_monospace(true);
    view.set_wrap_mode(gtk::WrapMode::WordChar);
    view.set_margin_top(8);
    view.set_margin_bottom(8);
    view.set_margin_start(8);
    view.set_margin_end(8);
    expander.add_row(&view);

    let inspect_btn = action_btn("Validate & Inspect", false);
    let row = plain_row("Run Profile Validation", Some("Read-only TOML check"));
    row.add_suffix(&inspect_btn);
    expander.add_row(&row);

    let ctx_p = ctx.clone();
    let view_p = view;
    inspect_btn.connect_clicked(move |btn| {
        let buf = view_p.buffer();
        let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        spawn_ipc(
            ctx_p.client.clone(),
            "profile.inspect",
            None,
            None,
            None,
            None,
            None,
            Some(json!({ "toml": text.as_str() })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        show_message_dialog(
                            &btn_done,
                            "Profile inspection",
                            &serde_json::to_string_pretty(&data).unwrap_or_default(),
                        );
                    }
                    Err(err) => show_message_dialog(&btn_done, "Invalid profile", &err),
                }
            },
        );
    });
    expander
}
