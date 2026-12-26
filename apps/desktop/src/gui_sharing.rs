//! Homes, Members, Single-use Invitations, Join Home, and Ownership Transfer GTK4 page.

use crate::gui_helpers::{
    UiCtx, action_btn, destructive_btn, empty_row, field_entry, page_container, s, section_group,
    show_message_dialog,
};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;

pub fn build_sharing_page(ctx: &UiCtx) -> gtk::ScrolledWindow {
    let (scroller, vbox) = page_container();

    // Homes CRUD.
    let home_group = section_group(
        "Homes",
        Some("Create or rename local authorization boundaries."),
    );
    let new_home_name = field_entry("New home name");
    let tz_entry = field_entry("IANA timezone (e.g. Asia/Kolkata)");
    tz_entry.set_text("UTC");
    let create_home_btn = action_btn("Create Home", true);
    let create_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Add Home")
        .build();
    create_row.add_suffix(&new_home_name);
    create_row.add_suffix(&tz_entry);
    create_row.add_suffix(&create_home_btn);
    let ctx_ch = ctx.clone();
    create_home_btn.connect_clicked(move |btn| {
        match ctx_ch.client.call(
            "home.create",
            None,
            None,
            None,
            None,
            None,
            Some(json!({ "name": new_home_name.text().as_str(), "timezone": tz_entry.text().as_str() })),
        ) {
            Ok(_) => ctx_ch.reload(),
            Err(err) => show_message_dialog(btn, "Create home failed", &err),
        }
    });
    home_group.add(&create_row);

    let rename_entry = field_entry("New name for selected home");
    let rename_btn = action_btn("Rename", false);
    let rename_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Rename Current Home")
        .subtitle(&ctx.home_id)
        .build();
    rename_row.add_suffix(&rename_entry);
    rename_row.add_suffix(&rename_btn);
    let ctx_rh = ctx.clone();
    rename_btn.connect_clicked(move |btn| {
        match ctx_rh.client.call(
            "home.rename",
            Some(&ctx_rh.home_id),
            None,
            None,
            None,
            None,
            Some(json!({ "name": rename_entry.text().as_str() })),
        ) {
            Ok(_) => ctx_rh.reload(),
            Err(err) => show_message_dialog(btn, "Rename home failed", &err),
        }
    });
    home_group.add(&rename_row);
    vbox.append(&home_group);

    let sharing_on = ctx.has_feature("sharing");
    if !sharing_on {
        let off_group = section_group("Household Sharing", None);
        off_group.add(&empty_row(
            "Sharing feature disabled in tuyad",
            "Rebuild tuyad with --features sharing (or run ./scripts/install.sh) to enable invitations, joining, revocation, and ownership transfer.",
        ));
        vbox.append(&off_group);
        return scroller;
    }

    // Join home with invite URL or token.
    let join_group = section_group(
        "Join a Home",
        Some("Paste a single-use invite URL (#invite=...) or token to redeem membership."),
    );
    let disp_entry = field_entry("Your display name");
    let tok_entry = field_entry("Invite URL or token");
    let join_btn = action_btn("Join Home", true);
    let join_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Redeem Invitation")
        .build();
    join_row.add_suffix(&disp_entry);
    join_row.add_suffix(&tok_entry);
    join_row.add_suffix(&join_btn);
    let ctx_j = ctx.clone();
    join_btn.connect_clicked(move |btn| {
        match ctx_j.client.call(
            "sharing.invite_redeem",
            None,
            None,
            None,
            None,
            None,
            Some(json!({
                "display_name": disp_entry.text().as_str(),
                "invite_url_or_token": tok_entry.text().as_str(),
            })),
        ) {
            Ok(resp) => {
                tok_entry.set_text("");
                show_message_dialog(
                    btn,
                    "Joined home",
                    &serde_json::to_string_pretty(resp.get("data").unwrap_or(&resp))
                        .unwrap_or_default(),
                );
                ctx_j.reload();
            }
            Err(err) => show_message_dialog(btn, "Join home failed", &err),
        }
    });
    join_group.add(&join_row);
    vbox.append(&join_group);

    // Create invitation with preview confirmation and explicit grants.
    let inv_group = section_group(
        "Create Invitation",
        Some("Single-use expiring link with the secret placed strictly in the URL fragment."),
    );
    let role_dd = gtk::DropDown::from_strings(&["guest", "member", "admin"]);
    let access_dd = gtk::DropDown::from_strings(&["view", "control"]);
    let ttl_entry = field_entry("TTL hours");
    ttl_entry.set_text("24");
    ttl_entry.set_width_chars(6);
    let conf_chk = gtk::CheckButton::with_label("Preview confirmed");
    conf_chk.set_valign(gtk::Align::Center);
    let inv_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Invite Settings")
        .build();
    inv_row.add_suffix(&role_dd);
    inv_row.add_suffix(&access_dd);
    inv_row.add_suffix(&ttl_entry);
    inv_row.add_suffix(&conf_chk);
    inv_group.add(&inv_row);

    let checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>> = Rc::new(RefCell::new(Vec::new()));
    for ch in ctx.arr("channels") {
        let cid = s(&ch, "id");
        let chk = gtk::CheckButton::new();
        let r = adw::ActionRow::builder()
            .use_markup(false)
            .title(s(&ch, "name"))
            .subtitle("Include in guest grant snapshot")
            .build();
        r.add_prefix(&chk);
        inv_group.add(&r);
        checks.borrow_mut().push((cid, chk));
    }
    let out_url = field_entry("Generated invite URL appears here once");
    out_url.set_editable(false);
    let issue_btn = action_btn("Generate Invite", true);
    let gen_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Issue Link")
        .build();
    gen_row.add_suffix(&out_url);
    gen_row.add_suffix(&issue_btn);
    let ctx_i = ctx.clone();
    issue_btn.connect_clicked(move |btn| {
        let roles = ["guest", "member", "admin"];
        let role = roles[usize::try_from(role_dd.selected()).unwrap_or(0)];
        let access = if access_dd.selected() == 1 {
            "control"
        } else {
            "view"
        };
        let ttl: u64 = ttl_entry.text().trim().parse().unwrap_or(24);
        let ch_ids: Vec<String> = checks
            .borrow()
            .iter()
            .filter(|(_, c)| c.is_active())
            .map(|(id, _)| id.clone())
            .collect();
        match ctx_i.client.call(
            "sharing.invite_create",
            Some(&ctx_i.home_id),
            None,
            None,
            None,
            None,
            Some(json!({
                "role": role,
                "access": access,
                "ttl_hours": ttl,
                "channel_ids": ch_ids,
                "preview_confirmed": conf_chk.is_active(),
            })),
        ) {
            Ok(resp) => {
                let url = resp
                    .get("data")
                    .and_then(|d| d.get("fragment_url"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                out_url.set_text(url);
                ctx_i.notify("Single-use invitation created (copy before closing)");
            }
            Err(err) => show_message_dialog(btn, "Invitation failed", &err),
        }
    });
    inv_group.add(&gen_row);
    vbox.append(&inv_group);

    // Members list + revoke + ownership transfer.
    let mem_group = section_group(
        "Household Members",
        Some("Separate from Smart Life native members."),
    );
    let members = ctx.arr("members");
    if members.is_empty() {
        mem_group.add(&empty_row(
            "Only the local owner",
            "Invite a member or guest above.",
        ));
    } else {
        for m in &members {
            let uid = s(m, "user_id");
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(s(m, "name"))
                .subtitle(format!("role={} · id={uid}", s(m, "role")))
                .build();
            let tr_btn = action_btn("Make Owner", false);
            let rev_btn = destructive_btn("Revoke");
            let (c1, u1) = (ctx.clone(), uid.clone());
            tr_btn.connect_clicked(move |btn| {
                match c1.client.call(
                    "sharing.transfer_ownership",
                    Some(&c1.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "new_owner_id": u1 })),
                ) {
                    Ok(_) => c1.reload(),
                    Err(err) => show_message_dialog(btn, "Transfer failed", &err),
                }
            });
            let (c2, u2) = (ctx.clone(), uid);
            rev_btn.connect_clicked(move |btn| {
                match c2.client.call(
                    "sharing.member_revoke",
                    Some(&c2.home_id),
                    None,
                    None,
                    None,
                    None,
                    Some(json!({ "user_id": u2 })),
                ) {
                    Ok(_) => c2.reload(),
                    Err(err) => show_message_dialog(btn, "Revoke failed", &err),
                }
            });
            row.add_suffix(&tr_btn);
            row.add_suffix(&rev_btn);
            mem_group.add(&row);
        }
    }
    vbox.append(&mem_group);
    scroller
}
