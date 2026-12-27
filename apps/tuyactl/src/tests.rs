use super::*;
use cli::ListScope;
use format::{format_list, format_waybar_line};

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn exit_codes_cover_uncertainty_groups_and_automations() {
    for (response, expected) in [
        (
            serde_json::json!({"event":"ok","status":"unknown"}),
            EXIT_PARTIAL,
        ),
        (
            serde_json::json!({"event":"ok","status":"failed"}),
            EXIT_FAIL,
        ),
        (
            serde_json::json!({"event":"ok","data":{"group":"g","confirmed":[{}],"unavailable":[{}]}}),
            EXIT_PARTIAL,
        ),
        (
            serde_json::json!({"event":"ok","data":{"group":"g","failed":[{}]}}),
            EXIT_FAIL,
        ),
        (
            serde_json::json!({"event":"ok","data":{"group":"g","confirmed":[{}]}}),
            EXIT_OK,
        ),
        (
            serde_json::json!({"event":"ok","data":{"run_id":"r1","status":"Succeeded","results":[]}}),
            EXIT_OK,
        ),
        (
            serde_json::json!({"event":"ok","data":{"run_id":"r2","status":"Partial","results":[]}}),
            EXIT_PARTIAL,
        ),
        (
            serde_json::json!({"event":"ok","data":{"run_id":"r3","status":"Failed","results":[{"outcome":"unknown"}]}}),
            EXIT_PARTIAL,
        ),
        (
            serde_json::json!({"event":"ok","data":{"run_id":"r4","status":"Denied","results":[]}}),
            EXIT_FAIL,
        ),
    ] {
        assert_eq!(exit_code_for_response(&response), expected);
    }
}

#[test]
fn parses_help_list_device_and_automation_commands() {
    assert!(matches!(
        parse_cli(argv(&["tuyactl", "-h"])),
        Ok(ParseOutcome::Help)
    ));
    assert!(matches!(
        parse_cli(argv(&["tuyactl", "automation", "--help"])),
        Ok(ParseOutcome::Help)
    ));
    assert!(matches!(
        parse_cli(argv(&["tuyactl", "--fixtures"])),
        Ok(ParseOutcome::Fixtures)
    ));
    assert!(parse_cli(argv(&["tuyactl", "--bogus"])).is_err());
    assert!(matches!(
        parse_cli(argv(&["tuyactl", "list"])),
        Ok(ParseOutcome::Ipc(cmd)) if cmd.request.op == "ui.snapshot" && cmd.list_scope == Some(ListScope::All)
    ));
    assert!(matches!(
        parse_cli(argv(&["tuyactl", "device", "list"])),
        Ok(ParseOutcome::Ipc(cmd)) if cmd.request.op == "ui.snapshot" && cmd.list_scope == Some(ListScope::Devices)
    ));
    assert!(matches!(
        parse_cli(argv(&["tuyactl", "--home", "h1", "channel", "set", "ch_porch", "off"])),
        Ok(ParseOutcome::Ipc(cmd)) if cmd.request.op == "channel.set" && cmd.request.value == Some(false)
    ));
    assert!(matches!(
        parse_cli(argv(&["tuyactl", "automation", "run", "auto_1"])),
        Ok(ParseOutcome::Ipc(cmd))
            if cmd.request.op == "automation.run"
            && cmd.request.payload.as_ref().is_some_and(|p| p["automation_id"] == "auto_1" && p["dry_run"] == false)
    ));
    assert!(matches!(
        parse_cli(argv(&["tuyactl", "automation", "run", "auto_1", "--dry-run"])),
        Ok(ParseOutcome::Ipc(cmd))
            if cmd.request.payload.as_ref().is_some_and(|p| p["dry_run"] == true)
    ));
    assert!(matches!(
        parse_cli(argv(&["tuyactl", "automation", "resume", "auto_1"])),
        Ok(ParseOutcome::Ipc(cmd))
            if cmd.request.op == "automation.pause"
            && cmd.request.payload.as_ref().is_some_and(|p| p["paused"] == false)
    ));
    assert!(matches!(
        parse_cli(argv(&["tuyactl", "automation", "stop", "on"])),
        Ok(ParseOutcome::Ipc(cmd))
            if cmd.request.op == "automation.global_stop"
            && cmd.request.payload.as_ref().is_some_and(|p| p["stopped"] == true)
    ));
}

#[test]
fn formats_list_and_waybar_lines() {
    let data = serde_json::json!({
        "selected_home_id": "h1",
        "homes": [{"id": "h1", "name": "Home", "timezone": "UTC"}],
        "rooms": [{"id": "r1", "name": "Hall"}],
        "devices": [{"id": "d1", "name": "Unit", "protocol": "3.5", "host_hint": "192.0.2.10", "has_key_ref": true}],
        "channels": [{"id": "c1", "name": "Light", "room_name": "Hall", "kind": "switch", "lan_dp": 1, "lan_verified": true, "value_json": "{\"type\":\"bool\",\"value\":true}", "revision": 3}],
        "groups": [{"id": "g1", "name": "Evening", "channel_ids": ["c1"]}],
        "automations": [{"id": "a1", "name": "Night", "kind": "scene", "enabled": true, "paused": false}]
    });
    let text = format_list(&data, ListScope::All);
    assert!(text.contains("* h1  Home"));
    assert!(text.contains("d1  Unit  [192.0.2.10 v3.5 key:ok]"));
    assert!(text.contains("c1  Light  [Hall · switch · dp:1 · rw · on · rev:3]"));
    assert!(text.contains("a1  Night  (scene · enabled)"));

    let snap = serde_json::json!({
        "event": "snapshot",
        "channels": [
            {"observed": {"value": {"type": "bool", "value": true}}},
            {"observed": {"value": {"type": "bool", "value": false}}}
        ]
    });
    let line: Value = serde_json::from_str(&format_waybar_line(&snap)).expect("waybar json");
    assert_eq!(line["text"], "1/2");
    assert_eq!(line["class"], "ok");
}
