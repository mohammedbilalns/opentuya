//! Homes, members, single-use invitations, and join-home settings section.

use crate::gui_helpers::{
    UiCtx, action_btn, empty_row, field_entry, plain_expander, plain_row, section_group,
    show_message_dialog, spawn_ipc,
};
use crate::gui_members::{build_invite_expander, build_members_expander};
use adw::prelude::*;
use libadwaita as adw;
use serde_json::{Value, json};

pub fn build_sharing_group(ctx: &UiCtx) -> adw::PreferencesGroup {
    let group = section_group(
        "Home & Sharing",
        Some("Manage local homes, household members, and guest invitations."),
    );
    group.add(&build_homes_expander(ctx));
    if !ctx.has_feature("sharing") {
        group.add(&empty_row(
            "Household sharing disabled",
            "Rebuild tuyad with --features sharing (or run ./scripts/install.sh) to enable invitations, joining, revocation, and ownership transfer.",
        ));
        return group;
    }
    group.add(&build_join_expander(ctx));
    group.add(&build_invite_expander(ctx));
    group.add(&build_members_expander(ctx));
    group
}

fn build_homes_expander(ctx: &UiCtx) -> adw::ExpanderRow {
    let expander = plain_expander(
        "Homes",
        Some("Rename the current home or create another local home"),
    );

    let rename_entry = field_entry("New name for current home");
    let rename_btn = action_btn("Rename", false);
    let rename_row = plain_row("Rename Current Home", Some(&ctx.home_id));
    rename_row.add_suffix(&rename_entry);
    rename_row.add_suffix(&rename_btn);
    expander.add_row(&rename_row);

    let ctx_r = ctx.clone();
    let entry_r = rename_entry.clone();
    rename_btn.connect_clicked(move |btn| {
        let name = entry_r.text().trim().to_owned();
        if name.is_empty() {
            show_message_dialog(btn, "Home name required", "Enter a new home name.");
            return;
        }
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_r.clone();
        spawn_ipc(
            ctx_r.client.clone(),
            "home.rename",
            Some(ctx_r.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({ "name": name })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(_) => {
                        ctx_done.notify("Home renamed");
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Rename home failed", &err),
                }
            },
        );
    });

    let name_entry = field_entry("New home name");
    let tz_entry = field_entry("IANA timezone (e.g. Asia/Kolkata)");
    tz_entry.set_text("UTC");
    let create_btn = action_btn("Create Home", true);
    let create_row = plain_row("Add Home", Some("Create a separate local home"));
    create_row.add_suffix(&name_entry);
    create_row.add_suffix(&tz_entry);
    create_row.add_suffix(&create_btn);
    expander.add_row(&create_row);

    let ctx_c = ctx.clone();
    let name_c = name_entry.clone();
    let tz_c = tz_entry.clone();
    create_btn.connect_clicked(move |btn| {
        let name = name_c.text().trim().to_owned();
        if name.is_empty() {
            show_message_dialog(btn, "Home name required", "Enter a name for the new home.");
            return;
        }
        let raw_timezone = tz_c.text().trim().to_owned();
        let timezone = if raw_timezone.is_empty() {
            "UTC".to_owned()
        } else {
            raw_timezone
        };
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_c.clone();
        spawn_ipc(
            ctx_c.client.clone(),
            "home.create",
            None,
            None,
            None,
            None,
            None,
            Some(json!({
                "name": name,
                "timezone": timezone,
            })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(_) => {
                        ctx_done.notify("Home created");
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Create home failed", &err),
                }
            },
        );
    });

    expander
}

fn build_join_expander(ctx: &UiCtx) -> adw::ExpanderRow {
    let expander = plain_expander(
        "Join a Home",
        Some("Paste a single-use invite URL (#invite=...) or token"),
    );
    let disp_entry = field_entry("Your display name");
    let tok_entry = field_entry("Invite URL or token");
    let join_btn = action_btn("Join Home", true);
    let join_row = plain_row("Redeem Invitation", Some("Single-use membership link"));
    join_row.add_suffix(&disp_entry);
    join_row.add_suffix(&tok_entry);
    join_row.add_suffix(&join_btn);
    expander.add_row(&join_row);

    let ctx_j = ctx.clone();
    let disp_j = disp_entry.clone();
    let tok_j = tok_entry.clone();
    join_btn.connect_clicked(move |btn| {
        let token = tok_j.text().trim().to_owned();
        if token.is_empty() {
            show_message_dialog(btn, "Invite required", "Paste an invite URL or token.");
            return;
        }
        let display_name = disp_j.text().trim().to_owned();
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let tok_done = tok_j.clone();
        let ctx_done = ctx_j.clone();
        spawn_ipc(
            ctx_j.client.clone(),
            "sharing.invite_redeem",
            None,
            None,
            None,
            None,
            None,
            Some(json!({
                "display_name": display_name,
                "invite_url_or_token": token,
            })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        tok_done.set_text("");
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        show_message_dialog(
                            &btn_done,
                            "Joined home",
                            &serde_json::to_string_pretty(&data).unwrap_or_default(),
                        );
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Join home failed", &err),
                }
            },
        );
    });
    expander
}
