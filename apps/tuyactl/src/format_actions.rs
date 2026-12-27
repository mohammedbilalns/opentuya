//! Output formatters for discovery, inspection, status, commands, and automations.

use crate::cli::ListScope;
use crate::format::{format_channel_line, format_list, parse_obs_value, push_section, s};
use serde_json::Value;
use std::fmt::Write as _;

pub(crate) fn format_discover(resp: &Value) -> String {
    let devices = resp["data"]["devices"]
        .as_array()
        .or_else(|| resp["devices"].as_array());
    let mut out = String::new();
    push_section(&mut out, "Discovered", devices, |d| {
        let vendor = d["masked_vendor_id"]
            .as_str()
            .or_else(|| d["vendor_masked"].as_str())
            .unwrap_or("-");
        let addr = d["addr"].as_str().unwrap_or("-");
        let proto = d["protocol"].as_str().unwrap_or("-");
        let tag = match d["enrolled"].as_bool() {
            Some(true) => "enrolled",
            Some(false) => "new",
            None => d["state"].as_str().unwrap_or("-"),
        };
        format!("  {vendor}  {addr}  v{proto}  [{tag}]")
    });
    if let Some(updated) = resp["data"]["updated_count"].as_u64() {
        let _ = writeln!(out, "Updated endpoints: {updated}");
    }
    out.trim_end().to_owned()
}

pub(crate) fn format_device_inspect(resp: &Value) -> String {
    let dev = &resp["device"];
    let mut out = String::new();
    let _ = writeln!(out, "{}  ({})", s(dev, "name"), s(dev, "id"));
    let vendor = dev["masked_vendor_id"]
        .as_str()
        .or_else(|| dev["vendor_masked"].as_str())
        .unwrap_or("-");
    let host = dev["host_hint"].as_str().unwrap_or("-");
    let proto = dev["protocol"].as_str().unwrap_or("-");
    let _ = writeln!(
        out,
        "  home: {}  vendor: {vendor}  host: {host}  v{proto}",
        s(dev, "home")
    );
    push_section(&mut out, "Channels", dev["channels"].as_array(), |ch| {
        if ch.get("value_json").is_some() || ch.get("lan_verified").is_some() {
            format_channel_line(ch)
        } else {
            let dp = ch["lan_dp"]
                .as_i64()
                .map_or_else(|| "-".to_owned(), |v| v.to_string());
            let rw = if ch["writable"].as_bool() == Some(true) {
                "rw"
            } else {
                "ro"
            };
            format!(
                "  {}  {}  [{} · dp:{dp} · {rw}]",
                s(ch, "id"),
                s(ch, "name"),
                s(ch, "kind")
            )
        }
    });
    out.trim_end().to_owned()
}

pub(crate) fn format_status(resp: &Value) -> String {
    if resp.get("data").and_then(|d| d.get("channels")).is_some() {
        return format_list(&resp["data"], ListScope::All);
    }
    let mut out = String::new();
    push_section(&mut out, "Channels", resp["channels"].as_array(), |ch| {
        let val = ch["observed"]["value"]["value"]
            .as_bool()
            .map_or("unknown", |b| if b { "on" } else { "off" });
        format!(
            "  {}  {}  [{} · {} · {val}]",
            s(ch, "channel"),
            s(ch, "name"),
            s(ch, "device"),
            s(ch, "state"),
        )
    });
    out.trim_end().to_owned()
}

pub(crate) fn format_ok_status(resp: &Value) -> String {
    let status = s(resp, "status");
    let msg = s(resp, "message");
    if msg.is_empty() {
        status.to_owned()
    } else {
        format!("{status}: {msg}")
    }
}

pub(crate) fn format_real_group(data: &Value) -> String {
    let mut out = format!("group {}", s(data, "group"));
    for bucket in ["confirmed", "failed", "unavailable", "unknown"] {
        if let Some(items) = data[bucket].as_array() {
            for item in items {
                let _ = write!(out, "\n  - {}: {bucket}", s(item, "channel_id"));
                let detail = s(item, "detail");
                if !detail.is_empty() {
                    let _ = write!(out, " ({detail})");
                }
            }
        }
    }
    out
}

pub(crate) fn format_fixture_command(resp: &Value) -> String {
    let ch = resp["channel"].as_str().unwrap_or("-");
    let status = resp["status"].as_str().unwrap_or("-");
    let rev = resp["revision"].as_u64().unwrap_or(0);
    format!("{ch}: {status} (revision {rev})")
}

pub(crate) fn format_fixture_group(resp: &Value) -> String {
    let mut out = format!(
        "group {}: {}",
        resp["group"].as_str().unwrap_or("-"),
        resp["status"].as_str().unwrap_or("-")
    );
    if let Some(items) = resp["results"].as_array() {
        for item in items {
            let _ = write!(
                out,
                "\n  - {}: {}",
                item["channel"].as_str().unwrap_or("-"),
                item["status"].as_str().unwrap_or("-")
            );
        }
    }
    out
}

pub(crate) fn format_automation_preview(data: &Value) -> String {
    let mut out = format!("{} ({})", s(data, "name"), s(data, "id"));
    if let Some(items) = data["items"].as_array() {
        for item in items {
            let current = parse_obs_value(item["current"].as_str());
            let desired = match item["desired"].as_bool() {
                Some(true) => "on",
                Some(false) => "off",
                None => "?",
            };
            let _ = write!(
                out,
                "\n  - {} ({}): {current} -> {desired}",
                s(item, "name"),
                s(item, "channel_id")
            );
        }
    }
    out
}

pub(crate) fn format_automation_run(data: &Value) -> String {
    let mode = if data["dry_run"].as_bool() == Some(true) {
        "dry-run"
    } else {
        "live"
    };
    let mut out = format!("{} ({mode}): {}", s(data, "status"), s(data, "detail"));
    if let Some(items) = data["results"].as_array() {
        for item in items {
            let _ = write!(
                out,
                "\n  - {}: {} ({})",
                s(item, "channel_id"),
                s(item, "outcome"),
                s(item, "detail")
            );
        }
    }
    out
}

pub(crate) fn format_automation_runs(data: &Value) -> String {
    let mut out = String::new();
    push_section(&mut out, "Runs", data["runs"].as_array(), |run| {
        let mode = if run["dry_run"].as_bool() == Some(true) {
            "dry-run"
        } else {
            "live"
        };
        format!(
            "  {}  {} ({mode})  {}",
            s(run, "id"),
            s(run, "status"),
            s(run, "detail")
        )
    });
    out.trim_end().to_owned()
}
