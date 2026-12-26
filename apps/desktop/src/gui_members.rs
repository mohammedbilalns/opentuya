//! Household invitations and member management settings expanders.

use crate::gui_helpers::{
    UiCtx, action_btn, confirm_dialog, destructive_btn, field_entry, plain_expander, plain_row, s,
    show_message_dialog, spawn_ipc,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

pub(crate) fn build_invite_expander(ctx: &UiCtx) -> adw::ExpanderRow {
    let expander = plain_expander(
        "Create Invitation",
        Some("Expiring single-use link with grants; secret stays in the URL fragment"),
    );
    let role_dd = gtk::DropDown::from_strings(&["guest", "member", "admin"]);
    let access_dd = gtk::DropDown::from_strings(&["view", "control"]);
    let ttl_entry = field_entry("TTL hours");
    ttl_entry.set_text("24");
    ttl_entry.set_width_chars(6);
    let conf_chk = gtk::CheckButton::with_label("Preview confirmed");
    conf_chk.set_valign(gtk::Align::Center);
    let inv_row = plain_row("Invite Settings", Some("Role, access, and expiry"));
    inv_row.add_suffix(&role_dd);
    inv_row.add_suffix(&access_dd);
    inv_row.add_suffix(&ttl_entry);
    inv_row.add_suffix(&conf_chk);
    expander.add_row(&inv_row);

    let checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>> = Rc::new(RefCell::new(Vec::new()));
    for ch in ctx.arr("channels") {
        let cid = s(&ch, "id");
        let chk = gtk::CheckButton::new();
        let row = plain_row(&s(&ch, "name"), Some("Include in guest grant snapshot"));
        row.add_prefix(&chk);
        row.set_activatable_widget(Some(&chk));
        expander.add_row(&row);
        checks.borrow_mut().push((cid, chk));
    }

    let out_url = field_entry("Generated invite URL appears here once");
    out_url.set_editable(false);
    let issue_btn = action_btn("Generate Invite", true);
    let gen_row = plain_row("Issue Link", Some("Copy the link before closing"));
    gen_row.add_suffix(&out_url);
    gen_row.add_suffix(&issue_btn);
    expander.add_row(&gen_row);

    let ctx_i = ctx.clone();
    let role_i = role_dd.clone();
    let access_i = access_dd.clone();
    let ttl_i = ttl_entry.clone();
    let conf_i = conf_chk.clone();
    let checks_i = Rc::clone(&checks);
    let out_i = out_url.clone();
    issue_btn.connect_clicked(move |btn| {
        let ttl_hours = match ttl_i.text().trim().parse::<u64>() {
            Ok(v) if v > 0 => v,
            _ => {
                show_message_dialog(
                    btn,
                    "Invalid TTL",
                    "TTL must be a positive whole number of hours.",
                );
                return;
            }
        };
        let roles = ["guest", "member", "admin"];
        let role = roles[usize::try_from(role_i.selected()).unwrap_or(0)];
        let access = if access_i.selected() == 1 {
            "control"
        } else {
            "view"
        };
        let channel_ids: Vec<String> = checks_i
            .borrow()
            .iter()
            .filter(|(_, c)| c.is_active())
            .map(|(id, _)| id.clone())
            .collect();
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_i.clone();
        let out_done = out_i.clone();
        let preview_confirmed = conf_i.is_active();
        spawn_ipc(
            ctx_i.client.clone(),
            "sharing.invite_create",
            Some(ctx_i.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({
                "role": role,
                "access": access,
                "ttl_hours": ttl_hours,
                "channel_ids": channel_ids,
                "preview_confirmed": preview_confirmed,
            })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        let url = resp
                            .get("data")
                            .and_then(|d| d.get("fragment_url"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        out_done.set_text(url);
                        ctx_done.notify("Single-use invitation created (copy before closing)");
                    }
                    Err(err) => show_message_dialog(&btn_done, "Invitation failed", &err),
                }
            },
        );
    });
    expander
}

pub(crate) fn build_members_expander(ctx: &UiCtx) -> adw::ExpanderRow {
    let expander = plain_expander(
        "Household Members",
        Some("Separate from Smart Life native members"),
    );
    let members = ctx.arr("members");
    if members.is_empty() {
        expander.add_row(&plain_row(
            "Only the local owner",
            Some("Invite a member or guest above."),
        ));
        return expander;
    }
    for m in &members {
        let uid = s(m, "user_id");
        let row = plain_row(
            &s(m, "name"),
            Some(&format!("role={} · id={uid}", s(m, "role"))),
        );
        let transfer_btn = action_btn("Make Owner", false);
        let revoke_btn = destructive_btn("Revoke");
        row.add_suffix(&transfer_btn);
        row.add_suffix(&revoke_btn);
        expander.add_row(&row);

        let ctx_t = ctx.clone();
        let uid_t = uid.clone();
        transfer_btn.connect_clicked(move |btn| {
            let ctx_cf = ctx_t.clone();
            let uid_cf = uid_t.clone();
            let anchor = btn.clone();
            confirm_dialog(
                btn,
                "Transfer ownership?",
                "The selected member becomes the home owner.",
                "Make Owner",
                true,
                move || {
                    let ctx_spawn = ctx_cf.clone();
                    let uid_spawn = uid_cf.clone();
                    let dialog_anchor = anchor.clone();
                    spawn_ipc(
                        ctx_spawn.client.clone(),
                        "sharing.transfer_ownership",
                        Some(ctx_spawn.home_id.clone()),
                        None,
                        None,
                        None,
                        None,
                        Some(json!({ "new_owner_id": uid_spawn })),
                        move |res| match res {
                            Ok(_) => {
                                ctx_spawn.notify("Ownership transferred");
                                ctx_spawn.reload();
                            }
                            Err(err) => {
                                show_message_dialog(&dialog_anchor, "Transfer failed", &err)
                            }
                        },
                    );
                },
            );
        });

        let ctx_v = ctx.clone();
        let uid_v = uid;
        revoke_btn.connect_clicked(move |btn| {
            let ctx_cf = ctx_v.clone();
            let uid_cf = uid_v.clone();
            let anchor = btn.clone();
            confirm_dialog(
                btn,
                "Revoke member?",
                "The member loses access to this home immediately.",
                "Revoke",
                true,
                move || {
                    let ctx_spawn = ctx_cf.clone();
                    let uid_spawn = uid_cf.clone();
                    let dialog_anchor = anchor.clone();
                    spawn_ipc(
                        ctx_spawn.client.clone(),
                        "sharing.member_revoke",
                        Some(ctx_spawn.home_id.clone()),
                        None,
                        None,
                        None,
                        None,
                        Some(json!({ "user_id": uid_spawn })),
                        move |res| match res {
                            Ok(_) => {
                                ctx_spawn.notify("Member revoked");
                                ctx_spawn.reload();
                            }
                            Err(err) => show_message_dialog(&dialog_anchor, "Revoke failed", &err),
                        },
                    );
                },
            );
        });
    }
    expander
}
