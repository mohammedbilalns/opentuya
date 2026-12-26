//! Cloud & Native Sharing, Inspector & TOML Profiles, and Backup/Audit/Diagnostics pages.

use crate::gui_helpers::{
    UiCtx, action_btn, b, destructive_btn, empty_row, field_entry, i, page_container, s,
    section_group, show_message_dialog,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::json;

pub fn build_cloud_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();
    let cloud_on = ctx.has_feature("cloud");
    let group = section_group(
        "Optional Cloud Accounts",
        Some(
            "Kept strictly separate from local homes. Every capability stays unavailable until an independent developer client and QR authorization succeed.",
        ),
    );
    if !cloud_on {
        group.add(&empty_row(
            "Cloud feature disabled in tuyad",
            "Local control works with zero cloud dependency. Rebuild tuyad with --features cloud to manage optional accounts.",
        ));
        vbox.append(&group);
        return scroller;
    }

    let prov_entry = field_entry("Provider (e.g. tuya / smart_life)");
    let reg_entry = field_entry("Region (e.g. IN, EU, US)");
    let lbl_entry = field_entry("Label");
    let add_btn = action_btn("Add Account", true);
    let add_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Register Account Slot")
        .build();
    add_row.add_suffix(&prov_entry);
    add_row.add_suffix(&reg_entry);
    add_row.add_suffix(&lbl_entry);
    add_row.add_suffix(&add_btn);
    let ctx_a = ctx.clone();
    add_btn.connect_clicked(move |btn| {
        match ctx_a.client.call(
            "cloud.account_add",
            None,
            None,
            None,
            None,
            None,
            Some(json!({
                "provider": prov_entry.text().as_str(),
                "region": reg_entry.text().as_str(),
                "label": lbl_entry.text().as_str(),
            })),
        ) {
            Ok(_) => ctx_a.reload(),
            Err(err) => show_message_dialog(btn, "Add account failed", &err),
        }
    });
    group.add(&add_row);

    let accts = ctx.arr("cloud_accounts");
    if accts.is_empty() {
        group.add(&empty_row(
            "No cloud accounts configured",
            "All local devices run offline on LAN with zero cloud dependency.",
        ));
    } else {
        for acct in &accts {
            let aid = s(acct, "id");
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(format!("{} ({})", s(acct, "label"), s(acct, "region")))
                .subtitle(format!(
                    "provider={} · capabilities=unavailable",
                    s(acct, "provider")
                ))
                .build();
            let disc_btn = destructive_btn("Disconnect");
            let ctx_d = ctx.clone();
            disc_btn.connect_clicked(move |btn| {
                match ctx_d.client.call(
                    "cloud.disconnect",
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "account_id": aid })),
                ) {
                    Ok(_) => ctx_d.reload(),
                    Err(err) => show_message_dialog(btn, "Disconnect failed", &err),
                }
            });
            row.add_suffix(&disc_btn);
            group.add(&row);
        }
    }
    vbox.append(&group);

    let native_group = section_group(
        "Native Smart Life Sharing (Read-Only)",
        Some(
            "Independent from household members. Use the vendor app until tested on an authorized Smart Life test home.",
        ),
    );
    native_group.add(&empty_row(
        "Native mutations disabled",
        "Denied native invitations never create local household invitations silently.",
    ));
    vbox.append(&native_group);
    scroller
}

pub fn build_inspector_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();

    let diag_group = section_group("Masked Device Diagnostics", None);
    let devices = ctx.arr("devices");
    if devices.is_empty() {
        diag_group.add(&empty_row(
            "No enrolled devices",
            "Import and probe a device first.",
        ));
    } else {
        for dev in &devices {
            diag_group.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title(s(dev, "name"))
                    .subtitle(format!(
                        "id={} vendor={} protocol={} key_in_keyring={}",
                        s(dev, "id"),
                        s(dev, "masked_vendor_id"),
                        dev.get("protocol")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("auto"),
                        b(dev, "has_key_ref")
                    ))
                    .build(),
            );
        }
    }
    vbox.append(&diag_group);

    let map_group = section_group(
        "Channel & DP Verification",
        Some(
            "Unknown properties stay read-only until you explicitly classify and verify each mapping.",
        ),
    );
    let channels = ctx.arr("channels");
    if channels.is_empty() {
        map_group.add(&empty_row(
            "No properties probed yet",
            "Use Probe DPs under Devices & Import.",
        ));
    } else {
        let kinds = ["unknown", "switch", "master_switch", "meter"];
        for ch in &channels {
            let cid = s(ch, "id");
            let cur_kind = s(ch, "kind");
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(format!("{} ({})", s(ch, "name"), s(ch, "device_name")))
                .subtitle(format!(
                    "dp={} lan_verified={} cloud_verified={}",
                    i(ch, "lan_dp").unwrap_or(0),
                    b(ch, "lan_verified"),
                    b(ch, "cloud_verified")
                ))
                .build();
            let dd = gtk::DropDown::from_strings(&kinds);
            if let Some(pos) = kinds.iter().position(|k| *k == cur_kind) {
                dd.set_selected(u32::try_from(pos).unwrap_or(0));
            }
            let lan_chk = gtk::CheckButton::with_label("LAN");
            lan_chk.set_active(b(ch, "lan_verified"));
            let cld_chk = gtk::CheckButton::with_label("Cloud");
            cld_chk.set_active(b(ch, "cloud_verified"));
            let save_btn = action_btn("Save", true);
            let ctx_v = ctx.clone();
            let dd_v = dd.clone();
            let lan_v = lan_chk.clone();
            let cld_v = cld_chk.clone();
            save_btn.connect_clicked(move |btn| {
                let kind = kinds[usize::try_from(dd_v.selected()).unwrap_or(0)];
                match ctx_v.client.call(
                    "channel.verify",
                    Some(&ctx_v.home_id),
                    Some(&cid),
                    None,
                    None,
                    None,
                    Some(json!({
                        "channel_id": cid,
                        "kind": kind,
                        "lan_verified": lan_v.is_active(),
                        "cloud_verified": cld_v.is_active(),
                    })),
                ) {
                    Ok(_) => ctx_v.reload(),
                    Err(err) => show_message_dialog(btn, "Verify failed", &err),
                }
            });
            row.add_suffix(&dd);
            row.add_suffix(&lan_chk);
            row.add_suffix(&cld_chk);
            row.add_suffix(&save_btn);
            map_group.add(&row);
        }
    }
    vbox.append(&map_group);

    let prof_group = section_group(
        "TOML Profile Inspector",
        Some("Validate and inspect a device profile read-only."),
    );
    let view = gtk::TextView::new();
    view.set_size_request(-1, 140);
    view.set_monospace(true);
    let inspect_btn = action_btn("Validate & Inspect", false);
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Run Profile Validation")
        .build();
    row.add_suffix(&inspect_btn);
    let ctx_p = ctx.clone();
    let view_p = view.clone();
    inspect_btn.connect_clicked(move |btn| {
        let buf = view_p.buffer();
        let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
        match ctx_p.client.call(
            "profile.inspect",
            None,
            None,
            None,
            None,
            None,
            Some(json!({ "toml": text.as_str() })),
        ) {
            Ok(resp) => show_message_dialog(
                btn,
                "Profile inspection",
                &serde_json::to_string_pretty(resp.get("data").unwrap_or(&resp))
                    .unwrap_or_default(),
            ),
            Err(err) => show_message_dialog(btn, "Invalid profile", &err),
        }
    });
    prof_group.add(&view);
    prof_group.add(&row);
    vbox.append(&prof_group);
    scroller
}

pub fn build_backup_audit_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();

    let bk_group = section_group(
        "Backup, Restore & Diagnostics",
        Some(&s(&ctx.snapshot, "db_path")),
    );
    let create_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Create Consistent SQLite Backup")
        .build();
    let bk_btn = action_btn("Backup Now", true);
    let diag_btn = action_btn("Export Redacted Diagnostics", false);
    create_row.add_suffix(&bk_btn);
    create_row.add_suffix(&diag_btn);
    let ctx_b = ctx.clone();
    bk_btn.connect_clicked(move |btn| {
        match ctx_b
            .client
            .call("backup.create", None, None, None, None, None, None)
        {
            Ok(resp) => show_message_dialog(
                btn,
                "Backup created",
                &serde_json::to_string_pretty(resp.get("data").unwrap_or(&resp))
                    .unwrap_or_default(),
            ),
            Err(err) => show_message_dialog(btn, "Backup failed", &err),
        }
    });
    let ctx_dg = ctx.clone();
    diag_btn.connect_clicked(move |btn| {
        match ctx_dg
            .client
            .call("diagnostics.export", None, None, None, None, None, None)
        {
            Ok(resp) => show_message_dialog(
                btn,
                "Redacted diagnostics",
                &serde_json::to_string_pretty(resp.get("data").unwrap_or(&resp))
                    .unwrap_or_default(),
            ),
            Err(err) => show_message_dialog(btn, "Diagnostics failed", &err),
        }
    });
    bk_group.add(&create_row);

    let src_entry = field_entry("Backup file path");
    let dst_entry = field_entry("Clean restore target path");
    let rst_btn = action_btn("Restore", false);
    let rst_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Restore to Clean Directory")
        .build();
    rst_row.add_suffix(&src_entry);
    rst_row.add_suffix(&dst_entry);
    rst_row.add_suffix(&rst_btn);
    let ctx_rs = ctx.clone();
    rst_btn.connect_clicked(move |btn| {
        match ctx_rs.client.call(
            "backup.restore",
            None,
            None,
            None,
            None,
            None,
            Some(json!({ "backup_path": src_entry.text().as_str(), "target_path": dst_entry.text().as_str() })),
        ) {
            Ok(resp) => show_message_dialog(
                btn,
                "Restore summary",
                &serde_json::to_string_pretty(resp.get("data").unwrap_or(&resp))
                    .unwrap_or_default(),
            ),
            Err(err) => show_message_dialog(btn, "Restore failed", &err),
        }
    });
    bk_group.add(&rst_row);
    vbox.append(&bk_group);

    let audit_group = section_group("Audit History", Some("Recent home-scoped actions."));
    let events = ctx.arr("audit");
    if events.is_empty() {
        audit_group.add(&empty_row(
            "No audit events yet",
            "Actions taken in this home appear here.",
        ));
    } else {
        for ev in &events {
            audit_group.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title(format!("{} — {}", s(ev, "action"), s(ev, "outcome")))
                    .subtitle(format!(
                        "seq={} target={}",
                        i(ev, "seq").unwrap_or(0),
                        ev.get("target_id")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("-")
                    ))
                    .build(),
            );
        }
    }
    vbox.append(&audit_group);
    scroller
}
