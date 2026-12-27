mod cli;
mod cli_ops;
mod format;
mod format_actions;
#[cfg(test)]
mod tests;

use cli::{ParseOutcome, USAGE, parse_cli};
use format::{print_response, print_watch_event};
use serde_json::Value;
use std::env;
use std::io::{self, Write};
use std::process::ExitCode;
use tuya_domain::fixtures;
use tuya_ipc::{default_socket_path, open_subscription_stream, read_value, send_request};

const EXIT_OK: u8 = 0;
const EXIT_FAIL: u8 = 1;
const EXIT_INVALID: u8 = 2;
const EXIT_PARTIAL: u8 = 3;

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
        Some("ok") if resp["data"]["run_id"].is_string() => {
            let has_unknown = resp["data"]["results"]
                .as_array()
                .is_some_and(|items| items.iter().any(|r| r["outcome"] == "unknown"));
            match resp["data"]["status"].as_str() {
                Some("Succeeded" | "Skipped") => EXIT_OK,
                Some("Partial") => EXIT_PARTIAL,
                _ if has_unknown => EXIT_PARTIAL,
                _ => EXIT_FAIL,
            }
        }
        Some("ok" | "command.result") if resp["status"].is_string() => {
            match resp["status"].as_str() {
                Some("confirmed") => EXIT_OK,
                Some("unknown") => EXIT_PARTIAL,
                _ => EXIT_FAIL,
            }
        }
        Some("group.result") => match resp["status"].as_str() {
            Some("confirmed") => EXIT_OK,
            Some("partial" | "unknown") => EXIT_PARTIAL,
            _ => EXIT_FAIL,
        },
        _ => EXIT_OK,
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
            print_response(&resp, &cmd.request.op, cmd.json, cmd.list_scope);
            ExitCode::from(exit_code_for_response(&resp))
        }
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "error: {err}");
            ExitCode::from(EXIT_FAIL)
        }
    }
}
