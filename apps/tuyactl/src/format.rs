//! Human-readable list, JSON, and Waybar output formatters for `tuyactl`.

use crate::cli::ListScope;
use crate::format_actions::{
    format_automation_preview, format_automation_run, format_automation_runs,
    format_device_inspect, format_discover, format_fixture_command, format_fixture_group,
    format_ok_status, format_real_group, format_status,
};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::{self, Write};

pub fn print_response(resp: &Value, op: &str, json_mode: bool, list_scope: Option<ListScope>) {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    if resp.get("event").and_then(Value::as_str) == Some("error") {
        let code = resp.get("code").and_then(Value::as_str).unwrap_or("error");
        let msg = resp.get("message").and_then(Value::as_str).unwrap_or("");
        if json_mode {
            let _ = writeln!(stdout, "{resp}");
        }
        let _ = writeln!(stderr, "error ({code}): {msg}");
        return;
    }
    if json_mode {
        if let Some(scope) = list_scope
            && let Some(key) = scope.snapshot_key()
            && let Some(slice) = resp.get("data").and_then(|d| d.get(key))
        {
            let _ = writeln!(stdout, "{slice}");
            return;
        }
        let _ = writeln!(stdout, "{resp}");
        return;
    }

    let rendered = if let Some(scope) = list_scope {
        format_list(&resp["data"], scope)
    } else {
        match (op, resp.get("event").and_then(Value::as_str)) {
            (_, Some("command.result")) => format_fixture_command(resp),
            (_, Some("group.result")) => format_fixture_group(resp),
            ("discover", _) => format_discover(resp),
            ("device.inspect", _) => format_device_inspect(resp),
            ("status", _) => format_status(resp),
            ("channel.set", Some("ok")) => format_ok_status(resp),
            ("group.set", Some("ok")) => format_real_group(&resp["data"]),
            ("automation.preview", Some("ok")) => format_automation_preview(&resp["data"]),
            ("automation.run", Some("ok")) => format_automation_run(&resp["data"]),
            ("automation.runs", Some("ok")) => format_automation_runs(&resp["data"]),
            ("automation.pause", Some("ok")) => {
                if resp["data"]["paused"].as_bool() == Some(true) {
                    "automation paused".to_owned()
                } else {
                    "automation resumed".to_owned()
                }
            }
            ("automation.global_stop", Some("ok")) => {
                if resp["data"]["global_stop"].as_bool() == Some(true) {
                    "global automation stop enabled".to_owned()
                } else {
                    "global automation stop cleared".to_owned()
                }
            }
            _ => resp.to_string(),
        }
    };
    let _ = writeln!(stdout, "{rendered}");
}

pub fn print_watch_event(resp: &Value, waybar: bool) {
    if waybar {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "{}", format_waybar_line(resp));
        let _ = stdout.flush();
    } else {
        print_response(resp, "subscribe", true, None);
    }
}

pub fn format_list(data: &Value, scope: ListScope) -> String {
    let mut out = String::new();
    let home = data["selected_home_id"].as_str().unwrap_or("-");
    let include = |target: ListScope| scope == ListScope::All || scope == target;

    if include(ListScope::Homes) {
        push_section(&mut out, "Homes", data["homes"].as_array(), |h| {
            let mark = if h["id"].as_str() == Some(home) {
                "*"
            } else {
                " "
            };
            format!(
                "{mark} {}  {}  ({})",
                s(h, "id"),
                s(h, "name"),
                s(h, "timezone")
            )
        });
    }
    if include(ListScope::Rooms) {
        push_section(&mut out, "Rooms", data["rooms"].as_array(), |r| {
            format!("  {}  {}", s(r, "id"), s(r, "name"))
        });
    }
    if include(ListScope::Devices) {
        push_section(&mut out, "Devices", data["devices"].as_array(), |d| {
            let proto = d["protocol"].as_str().unwrap_or("-");
            let host = d["host_hint"].as_str().unwrap_or("unlocated");
            let key = if d["has_key_ref"].as_bool() == Some(true) {
                "key:ok"
            } else {
                "key:missing"
            };
            format!(
                "  {}  {}  [{host} v{proto} {key}]",
                s(d, "id"),
                s(d, "name")
            )
        });
    }
    if include(ListScope::Channels) {
        push_section(
            &mut out,
            "Channels",
            data["channels"].as_array(),
            format_channel_line,
        );
    }
    if include(ListScope::Groups) {
        push_section(&mut out, "Groups", data["groups"].as_array(), |g| {
            let ids = g["channel_ids"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            format!("  {}  {}  [{ids}]", s(g, "id"), s(g, "name"))
        });
    }
    if include(ListScope::Automations) {
        push_section(
            &mut out,
            "Automations",
            data["automations"].as_array(),
            |a| {
                let state = if a["paused"].as_bool() == Some(true) {
                    "paused"
                } else if a["enabled"].as_bool() == Some(true) {
                    "enabled"
                } else {
                    "disabled"
                };
                format!(
                    "  {}  {}  ({} · {state})",
                    s(a, "id"),
                    s(a, "name"),
                    s(a, "kind")
                )
            },
        );
    }
    out.trim_end().to_owned()
}

pub(crate) fn push_section(
    out: &mut String,
    title: &str,
    items: Option<&Vec<Value>>,
    line: impl Fn(&Value) -> String,
) {
    let _ = writeln!(out, "{title}:");
    match items {
        Some(list) if !list.is_empty() => {
            for item in list {
                let _ = writeln!(out, "{}", line(item));
            }
        }
        _ => {
            let _ = writeln!(out, "  (none)");
        }
    }
}

pub(crate) fn format_channel_line(ch: &Value) -> String {
    let room = ch["room_name"].as_str().unwrap_or("-");
    let dp = ch["lan_dp"]
        .as_i64()
        .map_or_else(|| "-".to_owned(), |v| v.to_string());
    let mode = if ch["lan_verified"].as_bool() == Some(true) {
        "rw"
    } else {
        "ro"
    };
    let state = parse_obs_value(ch["value_json"].as_str());
    let rev = ch["revision"].as_i64().unwrap_or(0);
    format!(
        "  {}  {}  [{room} · {} · dp:{dp} · {mode} · {state} · rev:{rev}]",
        s(ch, "id"),
        s(ch, "name"),
        s(ch, "kind"),
    )
}

pub fn format_waybar_line(resp: &Value) -> String {
    let event = resp.get("event").and_then(Value::as_str).unwrap_or("event");
    let (text, class, tooltip) = match event {
        "snapshot" | "resync" => {
            let channels = resp["channels"].as_array().map_or(0, Vec::len);
            let on_count = resp["channels"].as_array().map_or(0, |items| {
                items
                    .iter()
                    .filter(|ch| ch["observed"]["value"]["value"].as_bool() == Some(true))
                    .count()
            });
            let class = if event == "resync" { "stale" } else { "ok" };
            (
                format!("{on_count}/{channels}"),
                class,
                format!("OpenTuya {event}: {on_count} on / {channels} channels"),
            )
        }
        "command.result" => {
            let status = resp["status"].as_str().unwrap_or("unknown");
            let class = if status == "confirmed" {
                "ok"
            } else {
                "warning"
            };
            (status.to_owned(), class, format!("Last command: {status}"))
        }
        _ => ("tuyad".to_owned(), "idle", format!("Event: {event}")),
    };
    json!({ "text": text, "tooltip": tooltip, "class": class }).to_string()
}

pub(crate) fn parse_obs_value(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return "unknown".to_owned();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return raw.to_owned();
    };
    match parsed["value"].as_bool() {
        Some(true) => "on".to_owned(),
        Some(false) => "off".to_owned(),
        None => parsed["value"].to_string(),
    }
}

pub(crate) fn s<'a>(val: &'a Value, key: &str) -> &'a str {
    val.get(key).and_then(Value::as_str).unwrap_or("-")
}
