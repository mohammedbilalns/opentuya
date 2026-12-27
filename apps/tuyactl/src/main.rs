use serde_json::Value;
use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};
use tuya_domain::fixtures;
use tuya_ipc::{
    IpcRequest, PROTOCOL_VERSION, default_socket_path, open_subscription_stream, read_value,
    send_request,
};

const EXIT_OK: u8 = 0;
const EXIT_FAIL: u8 = 1;
const EXIT_INVALID: u8 = 2;
const EXIT_PARTIAL: u8 = 3;

const USAGE: &str = "\
usage:
  tuyactl [--socket PATH] [--home HOME] [--json] discover
  tuyactl [--socket PATH] [--home HOME] [--json] device inspect <DEVICE>
  tuyactl [--socket PATH] [--home HOME] [--json] status
  tuyactl [--socket PATH] [--home HOME] [--json] channel set <CHANNEL> <on|off> [--expected-revision N] [--id REQ_ID]
  tuyactl [--socket PATH] [--home HOME] [--json] group set <GROUP> <on|off> [--id REQ_ID]
  tuyactl [--socket PATH] [--home HOME] [--json] watch [--since CURSOR] [--instance ID] [--count N] [--waybar]
  tuyactl --version | --fixtures

exit codes:
  0  confirmed success
  1  execution failure
  2  invalid input (including ambiguous display names)
  3  partial or uncertain outcome";

struct CliCommand {
    socket: Option<PathBuf>,
    json: bool,
    request: IpcRequest,
    watch_count: Option<usize>,
    waybar: bool,
}

fn default_req_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("req_{prefix}_{nanos}")
}

fn parse_bool(raw: &str) -> Result<bool, String> {
    match raw {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        other => Err(format!("invalid state {other:?}; use on or off")),
    }
}

fn next_arg<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, String> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| format!("missing value for {flag}"))
}

enum ParseOutcome {
    Help,
    Version,
    Fixtures,
    Ipc(Box<CliCommand>),
}

fn parse_cli(raw: impl IntoIterator<Item = String>) -> Result<ParseOutcome, String> {
    let args: Vec<String> = raw.into_iter().skip(1).collect();
    if args.is_empty() {
        return Ok(ParseOutcome::Version);
    }
    let mut socket: Option<PathBuf> = None;
    let mut home: Option<String> = None;
    let mut json = false;
    let mut rest: Vec<String> = Vec::new();
    let mut idx = 0;

    while idx < args.len() {
        match args[idx].as_str() {
            "--socket" => socket = Some(PathBuf::from(next_arg(&args, &mut idx, "--socket")?)),
            "--home" => home = Some(next_arg(&args, &mut idx, "--home")?.to_owned()),
            "--json" => json = true,
            "-h" | "--help" | "help" => return Ok(ParseOutcome::Help),
            "--version" => return Ok(ParseOutcome::Version),
            "--fixtures" => return Ok(ParseOutcome::Fixtures),
            other => rest.push(other.to_owned()),
        }
        idx += 1;
    }

    let Some(cmd) = rest.first().map(String::as_str) else {
        return Err(format!("missing command\n{USAGE}"));
    };

    let mut req = IpcRequest {
        v: PROTOCOL_VERSION,
        id: default_req_id("cli"),
        op: String::new(),
        home,
        device: None,
        channel: None,
        group: None,
        value: None,
        expected_revision: None,
        since_cursor: None,
        instance_id: None,
        payload: None,
    };
    let mut watch_count: Option<usize> = None;
    let mut waybar = false;

    match cmd {
        "discover" => req.op = "discover".to_owned(),
        "status" => req.op = "status".to_owned(),
        "device" if rest.get(1).map(String::as_str) == Some("inspect") => {
            let dev = rest
                .get(2)
                .ok_or_else(|| "device inspect requires a device id or name".to_owned())?;
            req.op = "device.inspect".to_owned();
            req.device = Some(dev.clone());
        }
        "channel" if rest.get(1).map(String::as_str) == Some("set") => {
            let ch = rest
                .get(2)
                .ok_or_else(|| "channel set requires a channel id or name".to_owned())?;
            let val = rest
                .get(3)
                .ok_or_else(|| "channel set requires on or off".to_owned())?;
            req.op = "channel.set".to_owned();
            req.channel = Some(ch.clone());
            req.value = Some(parse_bool(val)?);
            parse_set_options(&rest[4..], &mut req)?;
        }
        "group" if rest.get(1).map(String::as_str) == Some("set") => {
            let grp = rest
                .get(2)
                .ok_or_else(|| "group set requires a group id or name".to_owned())?;
            let val = rest
                .get(3)
                .ok_or_else(|| "group set requires on or off".to_owned())?;
            req.op = "group.set".to_owned();
            req.group = Some(grp.clone());
            req.value = Some(parse_bool(val)?);
            parse_set_options(&rest[4..], &mut req)?;
        }
        "watch" => {
            req.op = "subscribe".to_owned();
            let mut w_idx = 1;
            while w_idx < rest.len() {
                match rest[w_idx].as_str() {
                    "--since" => {
                        let raw_val = next_arg(&rest, &mut w_idx, "--since")?;
                        req.since_cursor = Some(
                            raw_val
                                .parse::<u64>()
                                .map_err(|_| format!("invalid cursor {raw_val:?}"))?,
                        );
                    }
                    "--instance" => {
                        req.instance_id =
                            Some(next_arg(&rest, &mut w_idx, "--instance")?.to_owned());
                    }
                    "--count" => {
                        let raw_val = next_arg(&rest, &mut w_idx, "--count")?;
                        watch_count = Some(
                            raw_val
                                .parse::<usize>()
                                .map_err(|_| format!("invalid count {raw_val:?}"))?,
                        );
                    }
                    "--waybar" => waybar = true,
                    other => return Err(format!("unknown watch option {other:?}")),
                }
                w_idx += 1;
            }
        }
        other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
    }

    Ok(ParseOutcome::Ipc(Box::new(CliCommand {
        socket,
        json,
        request: req,
        watch_count,
        waybar,
    })))
}

fn parse_set_options(args: &[String], req: &mut IpcRequest) -> Result<(), String> {
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--expected-revision" => {
                let raw_val = next_arg(args, &mut idx, "--expected-revision")?;
                req.expected_revision = Some(
                    raw_val
                        .parse::<u64>()
                        .map_err(|_| format!("invalid revision {raw_val:?}"))?,
                );
            }
            "--id" => req.id = next_arg(args, &mut idx, "--id")?.to_owned(),
            other => return Err(format!("unknown option {other:?}")),
        }
        idx += 1;
    }
    Ok(())
}

fn exit_code_for_response(resp: &Value) -> u8 {
    match resp.get("event").and_then(Value::as_str) {
        Some("error") => match resp.get("code").and_then(Value::as_str) {
            Some(
                "invalid_value"
                | "ambiguous_name"
                | "malformed_json"
                | "unsupported_version"
                | "invalid_request_id"
                | "frame_too_large",
            ) => EXIT_INVALID,
            _ => EXIT_FAIL,
        },
        Some("ok") if resp["data"]["group"].is_string() => {
            let any = |key: &str| {
                resp["data"][key]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            };
            if any("unknown") || (any("confirmed") && (any("failed") || any("unavailable"))) {
                EXIT_PARTIAL
            } else if any("failed") || any("unavailable") {
                EXIT_FAIL
            } else {
                EXIT_OK
            }
        }
        Some("ok" | "command.result") if resp["status"].is_string() => {
            match resp.get("status").and_then(Value::as_str) {
                Some("confirmed") => EXIT_OK,
                Some("unknown") => EXIT_PARTIAL,
                _ => EXIT_FAIL,
            }
        }
        Some("group.result") => match resp.get("status").and_then(Value::as_str) {
            Some("confirmed") => EXIT_OK,
            Some("partial" | "unknown") => EXIT_PARTIAL,
            _ => EXIT_FAIL,
        },
        _ => EXIT_OK,
    }
}

fn print_response(resp: &Value, json_mode: bool) {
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
        let _ = writeln!(stdout, "{resp}");
        return;
    }
    match resp.get("event").and_then(Value::as_str) {
        Some("command.result") => {
            let ch = resp.get("channel").and_then(Value::as_str).unwrap_or("-");
            let status = resp.get("status").and_then(Value::as_str).unwrap_or("-");
            let rev = resp.get("revision").and_then(Value::as_u64).unwrap_or(0);
            let _ = writeln!(stdout, "{ch}: {status} (revision {rev})");
        }
        Some("group.result") => {
            let grp = resp.get("group").and_then(Value::as_str).unwrap_or("-");
            let status = resp.get("status").and_then(Value::as_str).unwrap_or("-");
            let _ = writeln!(stdout, "group {grp}: {status}");
            if let Some(items) = resp.get("results").and_then(Value::as_array) {
                for item in items {
                    let ch = item.get("channel").and_then(Value::as_str).unwrap_or("-");
                    let st = item.get("status").and_then(Value::as_str).unwrap_or("-");
                    let _ = writeln!(stdout, "  - {ch}: {st}");
                }
            }
        }
        _ => {
            let _ = writeln!(stdout, "{resp}");
        }
    }
}

fn format_waybar_line(resp: &Value) -> String {
    let event = resp.get("event").and_then(Value::as_str).unwrap_or("event");
    let (text, class, tooltip) = match event {
        "snapshot" | "resync" => {
            let channels = resp
                .get("channels")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let on_count = resp
                .get("channels")
                .and_then(Value::as_array)
                .map_or(0, |items| {
                    items
                        .iter()
                        .filter(|ch| {
                            ch.get("observed")
                                .and_then(|o| o.get("value"))
                                .and_then(|v| v.get("value"))
                                .and_then(Value::as_bool)
                                == Some(true)
                        })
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
            let status = resp
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let class = if status == "confirmed" {
                "ok"
            } else {
                "warning"
            };
            (status.to_owned(), class, format!("Last command: {status}"))
        }
        _ => ("tuyad".to_owned(), "idle", format!("Event: {event}")),
    };
    serde_json::json!({
        "text": text,
        "tooltip": tooltip,
        "class": class,
    })
    .to_string()
}

fn print_watch_event(resp: &Value, waybar: bool) {
    if waybar {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "{}", format_waybar_line(resp));
        let _ = stdout.flush();
    } else {
        print_response(resp, true);
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let outcome = match parse_cli(env::args()) {
        Ok(outcome) => outcome,
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "error: {err}");
            return ExitCode::from(EXIT_INVALID);
        }
    };
    let cmd = match outcome {
        ParseOutcome::Help => {
            let _ = writeln!(io::stdout().lock(), "{USAGE}");
            return ExitCode::from(EXIT_OK);
        }
        ParseOutcome::Version => {
            let _ = writeln!(io::stdout().lock(), "tuyactl {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::from(EXIT_OK);
        }
        ParseOutcome::Fixtures => match fixtures::all_devices() {
            Ok(devices) => {
                let _ = writeln!(io::stdout().lock(), "synthetic fixtures: {}", devices.len());
                return ExitCode::from(EXIT_OK);
            }
            Err(err) => {
                let _ = writeln!(io::stderr().lock(), "fixture validation failed: {err}");
                return ExitCode::from(EXIT_FAIL);
            }
        },
        ParseOutcome::Ipc(cmd) => *cmd,
    };

    let socket = match cmd.socket {
        Some(path) => path,
        None => match default_socket_path() {
            Ok(path) => path,
            Err(err) => {
                let _ = writeln!(io::stderr().lock(), "error: {err}");
                return ExitCode::from(EXIT_FAIL);
            }
        },
    };

    if cmd.request.op == "subscribe" {
        let (initial, mut reader) = match open_subscription_stream(&socket, &cmd.request).await {
            Ok(pair) => pair,
            Err(err) => {
                let _ = writeln!(io::stderr().lock(), "error: {err}");
                return ExitCode::from(EXIT_FAIL);
            }
        };
        print_watch_event(&initial, cmd.waybar);
        let code = exit_code_for_response(&initial);
        if code != EXIT_OK {
            return ExitCode::from(code);
        }
        let max_events = cmd.watch_count.unwrap_or(usize::MAX);
        let mut seen = 0usize;
        while seen < max_events {
            match read_value(&mut reader).await {
                Ok(ev) => {
                    print_watch_event(&ev, cmd.waybar);
                    seen += 1;
                }
                Err(_) => break,
            }
        }
        return ExitCode::from(EXIT_OK);
    }

    match send_request(&socket, &cmd.request).await {
        Ok(resp) => {
            print_response(&resp, cmd.json);
            ExitCode::from(exit_code_for_response(&resp))
        }
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "error: {err}");
            ExitCode::from(EXIT_FAIL)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn real_daemon_uncertainty_and_partial_groups_do_not_report_success() {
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
        ] {
            assert_eq!(exit_code_for_response(&response), expected);
        }
    }

    #[test]
    fn parses_fixtures_and_rejects_unknown_flag() {
        assert!(matches!(
            parse_cli(argv(&["tuyactl", "--fixtures"])),
            Ok(ParseOutcome::Fixtures)
        ));
        assert!(parse_cli(argv(&["tuyactl", "--bogus"])).is_err());
        assert!(matches!(
            parse_cli(argv(&["tuyactl", "--home", "h1", "channel", "set", "ch_porch", "off"])),
            Ok(ParseOutcome::Ipc(cmd)) if cmd.request.op == "channel.set" && cmd.request.value == Some(false)
        ));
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
}
