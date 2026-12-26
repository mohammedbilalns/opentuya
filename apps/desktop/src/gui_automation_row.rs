//! Expandable saved scene/rule row with pause, preview, dry-run, and history actions.

use crate::gui_format::parse_observation_summary;
use crate::gui_helpers::{
    UiCtx, action_btn, b, plain_expander, plain_row, s, show_message_dialog, spawn_ipc,
};
use adw::prelude::*;
use libadwaita as adw;
use serde_json::{Value, json};

pub fn build_saved_row(ctx: &UiCtx, auto: &Value) -> adw::ExpanderRow {
    let aid = s(auto, "id");
    let paused = b(auto, "paused");
    let enabled = b(auto, "enabled");
    let state = if paused {
        "Paused"
    } else if enabled {
        "Active"
    } else {
        "Disabled"
    };
    let expander = plain_expander(
        &s(auto, "name"),
        Some(&format!("{} · {state}", s(auto, "kind"))),
    );

    let pause_btn = action_btn(if paused { "Resume" } else { "Pause" }, false);
    expander.add_suffix(&pause_btn);
    let ctx_p = ctx.clone();
    let aid_p = aid.clone();
    pause_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let ctx_done = ctx_p.clone();
        spawn_ipc(
            ctx_p.client.clone(),
            "automation.pause",
            Some(ctx_p.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(json!({ "automation_id": aid_p, "paused": !paused })),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(_) => {
                        ctx_done.notify(if paused {
                            "Automation resumed"
                        } else {
                            "Automation paused"
                        });
                        ctx_done.reload();
                    }
                    Err(err) => show_message_dialog(&btn_done, "Pause toggle failed", &err),
                }
            },
        );
    });

    let preview_btn = action_btn("Preview", false);
    let preview_row = plain_row(
        "Preview Actions",
        Some("See what this automation would change"),
    );
    preview_row.add_suffix(&preview_btn);
    expander.add_row(&preview_row);
    let ctx_prev = ctx.clone();
    let aid_prev = aid.clone();
    preview_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let payload = json!({ "automation_id": aid_prev });
        spawn_ipc(
            ctx_prev.client.clone(),
            "automation.preview",
            Some(ctx_prev.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(payload),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        show_message_dialog(&btn_done, "Scene preview", &format_preview(&data));
                    }
                    Err(err) => show_message_dialog(&btn_done, "Preview failed", &err),
                }
            },
        );
    });

    let dry_btn = action_btn("Dry Run", true);
    let dry_row = plain_row(
        "Dry Run",
        Some("Simulate execution without touching devices"),
    );
    dry_row.add_suffix(&dry_btn);
    expander.add_row(&dry_row);
    let ctx_dry = ctx.clone();
    let aid_dry = aid.clone();
    dry_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let payload = json!({ "automation_id": aid_dry, "dry_run": true });
        spawn_ipc(
            ctx_dry.client.clone(),
            "automation.run",
            Some(ctx_dry.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(payload),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        show_message_dialog(&btn_done, "Dry-run result", &format_run(&data));
                    }
                    Err(err) => show_message_dialog(&btn_done, "Dry run failed", &err),
                }
            },
        );
    });

    let hist_btn = action_btn("History", false);
    let hist_row = plain_row("Execution History", Some("Recent runs for this automation"));
    hist_row.add_suffix(&hist_btn);
    expander.add_row(&hist_row);
    let ctx_h = ctx.clone();
    let aid_h = aid;
    hist_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn_done = btn.clone();
        let payload = json!({ "automation_id": aid_h });
        spawn_ipc(
            ctx_h.client.clone(),
            "automation.runs",
            Some(ctx_h.home_id.clone()),
            None,
            None,
            None,
            None,
            Some(payload),
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(resp) => {
                        let data = resp.get("data").cloned().unwrap_or(Value::Null);
                        show_message_dialog(&btn_done, "Execution history", &format_runs(&data));
                    }
                    Err(err) => show_message_dialog(&btn_done, "History failed", &err),
                }
            },
        );
    });

    expander
}

fn format_preview(data: &Value) -> String {
    let items = data
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        return "No actions defined.".to_owned();
    }
    items
        .iter()
        .map(|item| {
            let (_, current) =
                parse_observation_summary(item.get("current").and_then(Value::as_str));
            let desired = match item.get("desired").and_then(Value::as_bool) {
                Some(true) => "On",
                Some(false) => "Off",
                None => "?",
            };
            format!("• {}: {current} → {desired}", s(item, "name"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_run(data: &Value) -> String {
    let mode = if b(data, "dry_run") {
        "Dry run"
    } else {
        "Live"
    };
    format!("{} — {mode}\n{}", s(data, "status"), s(data, "detail"))
}

fn format_runs(data: &Value) -> String {
    let runs = data
        .get("runs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if runs.is_empty() {
        return "No runs recorded yet.".to_owned();
    }
    runs.iter()
        .map(|run| {
            let mode = if b(run, "dry_run") { "dry run" } else { "live" };
            format!("• {} ({mode}) — {}", s(run, "status"), s(run, "detail"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}
