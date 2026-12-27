//! Advanced settings group: diagnostics, optional cloud slots, backups, and audit history.

use crate::gui_backup::{AuditRows, build_backup_expander};
use crate::gui_diagnostics::build_diagnostics_expanders;
use crate::gui_helpers::{
    UiCtx, action_btn, destructive_btn, empty_row, field_entry, plain_expander, plain_row, s,
    section_group, show_message_dialog, spawn_ipc,
};
use adw::prelude::*;
use libadwaita as adw;
use serde_json::json;

pub fn build_advanced_group(ctx: &UiCtx) -> (adw::PreferencesGroup, AuditRows) {
    let group = section_group(
        "Advanced",
        Some("Optional cloud slots, diagnostics, profile inspection, backups, and audit history."),
    );
    for expander in build_diagnostics_expanders(ctx) {
        group.add(&expander);
    }
    group.add(&build_cloud_expander(ctx));
    group.add(&build_backup_expander(ctx));
    let audit = AuditRows::new(&ctx.snapshot);
    group.add(&audit.expander);
    (group, audit)
}

fn build_cloud_expander(ctx: &UiCtx) -> adw::ExpanderRow {
    let expander = plain_expander(
        "Cloud Accounts (Optional)",
        Some("Strictly separate from local homes; capabilities stay disabled"),
    );
    if !ctx.has_feature("cloud") {
        expander.add_row(&empty_row(
            "Cloud feature disabled in tuyad",
            "Local control works with zero cloud dependency. Rebuild tuyad with --features cloud to manage optional accounts.",
        ));
        expander.add_row(&plain_row(
            "Native Smart Life Sharing (Read-Only)",
            Some("Native mutations disabled; denied native invitations never create local household invitations silently."),
        ));
        return expander;
    }

    let provider_entry = field_entry("Provider (e.g. tuya / smart_life)");
    let region_entry = field_entry("Region (e.g. IN, EU, US)");
    let label_entry = field_entry("Label");
    let add_btn = action_btn("Add Account", true);
    let add_row = plain_row(
        "Register Account Slot",
        Some("Metadata only; all cloud capabilities stay unavailable"),
    );
    add_row.add_suffix(&provider_entry);
    add_row.add_suffix(&region_entry);
    add_row.add_suffix(&label_entry);
    add_row.add_suffix(&add_btn);
    expander.add_row(&add_row);

    let ctx_a = ctx.clone();
    let prov_a = provider_entry.clone();
    let reg_a = region_entry.clone();
    let lbl_a = label_entry.clone();
    add_btn.connect_clicked(move |btn| {
        let provider = prov_a.text().trim().to_owned();
        let region = reg_a.text().trim().to_owned();
        if provider.is_empty() || region.is_empty() {
            show_message_dialog(
                btn,
                "Provider and region required",
                "Enter provider and region.",
            );
            return;
        }
        let label = lbl_a.text().trim().to_owned();
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_a.clone();
        spawn_ipc(
            ctx_a.client.clone(),
            "cloud.account_add",
            None,
            None,
            None,
            None,
            None,
            Some(json!({ "provider": provider, "region": region, "label": label })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(_) => {
                        ctx_done.notify("Cloud account slot added (capabilities disabled)");
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Add account failed", &err),
                }
            },
        );
    });

    let accounts = ctx.arr("cloud_accounts");
    if accounts.is_empty() {
        expander.add_row(&empty_row(
            "No cloud accounts configured",
            "All local devices run offline on LAN with zero cloud dependency.",
        ));
    } else {
        for acct in accounts {
            let aid = s(acct, "id");
            let row = plain_row(
                &format!("{} ({})", s(acct, "label"), s(acct, "region")),
                Some(&format!(
                    "provider={} · capabilities=unavailable",
                    s(acct, "provider")
                )),
            );
            let disconnect_btn = destructive_btn("Disconnect");
            row.add_suffix(&disconnect_btn);
            expander.add_row(&row);

            let ctx_d = ctx.clone();
            let aid_d = aid;
            disconnect_btn.connect_clicked(move |btn| {
                let ctx_cf = ctx_d.clone();
                let aid_cf = aid_d.clone();
                let anchor = btn.clone();
                crate::gui_helpers::confirm_dialog(
                    btn,
                    "Disconnect cloud account?",
                    "Local homes and devices are preserved.",
                    "Disconnect",
                    true,
                    move || {
                        let ctx_spawn = ctx_cf.clone();
                        let aid_spawn = aid_cf.clone();
                        let dialog_anchor = anchor.clone();
                        spawn_ipc(
                            ctx_spawn.client.clone(),
                            "cloud.disconnect",
                            None,
                            None,
                            None,
                            None,
                            None,
                            Some(json!({ "account_id": aid_spawn })),
                            move |res| match res {
                                Ok(_) => {
                                    ctx_spawn.notify(
                                        "Cloud account disconnected; local homes preserved",
                                    );
                                    ctx_spawn.reload();
                                }
                                Err(err) => {
                                    show_message_dialog(&dialog_anchor, "Disconnect failed", &err);
                                }
                            },
                        );
                    },
                );
            });
        }
    }
    expander.add_row(&plain_row(
        "Native Smart Life Sharing (Read-Only)",
        Some("Native mutations disabled; denied native invitations never create local household invitations silently."),
    ));
    expander
}
