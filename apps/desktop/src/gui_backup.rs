//! Backup/restore, diagnostics export, and audit history expanders.

use crate::gui_helpers::{
    UiCtx, action_btn, array, empty_row, field_entry, i, plain_expander, plain_row, s,
    show_message_dialog, spawn_ipc,
};
use adw::prelude::*;
use libadwaita as adw;
use serde_json::{Value, json};

pub(crate) fn build_backup_expander(ctx: &UiCtx) -> adw::ExpanderRow {
    let db_path = s(&ctx.snapshot, "db_path");
    let expander = plain_expander(
        "Backup, Restore & Diagnostics",
        Some(&format!("SQLite database: {db_path}")),
    );

    let backup_btn = action_btn("Backup Now", true);
    let diag_btn = action_btn("Export Redacted Diagnostics", false);
    let action_row = plain_row(
        "Consistent SQLite Backup",
        Some("Local backup or redacted diagnostics export"),
    );
    action_row.add_suffix(&backup_btn);
    action_row.add_suffix(&diag_btn);
    expander.add_row(&action_row);

    let ctx_b = ctx.clone();
    backup_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        spawn_ipc(
            ctx_b.client.clone(),
            "backup.create",
            None,
            None,
            None,
            None,
            None,
            None,
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        show_message_dialog(
                            &btn_done,
                            "Backup created",
                            &serde_json::to_string_pretty(&data).unwrap_or_default(),
                        );
                    }
                    Err(err) => show_message_dialog(&btn_done, "Backup failed", &err),
                }
            },
        );
    });

    let ctx_d = ctx.clone();
    diag_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        spawn_ipc(
            ctx_d.client.clone(),
            "diagnostics.export",
            None,
            None,
            None,
            None,
            None,
            None,
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        show_message_dialog(
                            &btn_done,
                            "Redacted diagnostics",
                            &serde_json::to_string_pretty(&data).unwrap_or_default(),
                        );
                    }
                    Err(err) => show_message_dialog(&btn_done, "Diagnostics failed", &err),
                }
            },
        );
    });

    let src_entry = field_entry("Backup file path");
    let dst_entry = field_entry("Clean restore target path");
    let restore_btn = action_btn("Restore", false);
    let restore_row = plain_row(
        "Restore to Clean Directory",
        Some("Restore into a fresh database path; active homes are untouched"),
    );
    restore_row.add_suffix(&src_entry);
    restore_row.add_suffix(&dst_entry);
    restore_row.add_suffix(&restore_btn);
    expander.add_row(&restore_row);

    let ctx_r = ctx.clone();
    let src_r = src_entry;
    let dst_r = dst_entry;
    restore_btn.connect_clicked(move |btn| {
        let src = src_r.text().trim().to_owned();
        let dst = dst_r.text().trim().to_owned();
        if src.is_empty() || dst.is_empty() {
            show_message_dialog(
                btn,
                "Paths required",
                "Enter both the backup file path and clean restore target.",
            );
            return;
        }
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        spawn_ipc(
            ctx_r.client.clone(),
            "backup.restore",
            None,
            None,
            None,
            None,
            None,
            Some(json!({ "backup_path": src, "target_path": dst })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        show_message_dialog(
                            &btn_done,
                            "Restore verified",
                            &serde_json::to_string_pretty(&data).unwrap_or_default(),
                        );
                    }
                    Err(err) => show_message_dialog(&btn_done, "Restore failed", &err),
                }
            },
        );
    });
    expander
}

pub struct AuditRows {
    pub expander: adw::ExpanderRow,
    rows: Vec<adw::ActionRow>,
}

impl AuditRows {
    pub fn new(snapshot: &Value) -> Self {
        let mut audit = Self {
            expander: plain_expander(
                "Audit History",
                Some("Recent home-scoped actions, newest first"),
            ),
            rows: Vec::new(),
        };
        audit.update(snapshot);
        audit
    }

    pub fn update(&mut self, snapshot: &Value) {
        for row in self.rows.drain(..) {
            self.expander.remove(&row);
        }
        let events = array(snapshot, "audit");
        if events.is_empty() {
            self.rows.push(empty_row(
                "No audit events yet",
                "Actions taken in this home appear here.",
            ));
        }
        self.rows.extend(events.iter().take(25).map(|ev| {
            let target = ev.get("target_id").and_then(Value::as_str).unwrap_or("-");
            plain_row(
                &format!("{} — {}", s(ev, "action"), s(ev, "outcome")),
                Some(&format!(
                    "seq={} · target={target}",
                    i(ev, "seq").unwrap_or(0)
                )),
            )
        }));
        for row in &self.rows {
            self.expander.add_row(row);
        }
    }
}
