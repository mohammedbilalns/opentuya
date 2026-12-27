//! Subcommand argument parsers for `tuyactl`.

use crate::cli::{ListScope, USAGE, next_arg, parse_bool};
use serde_json::json;
use tuya_ipc::IpcRequest;

pub(crate) fn parse_automation(
    args: &[String],
    req: &mut IpcRequest,
    list_scope: &mut Option<ListScope>,
) -> Result<(), String> {
    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "list" => {
            req.op = "ui.snapshot".to_owned();
            *list_scope = Some(ListScope::Automations);
        }
        "preview" => {
            let id = args
                .get(1)
                .ok_or_else(|| "automation preview requires an automation id".to_owned())?;
            req.op = "automation.preview".to_owned();
            req.payload = Some(json!({ "automation_id": id }));
        }
        "run" => {
            let id = args
                .get(1)
                .ok_or_else(|| "automation run requires an automation id".to_owned())?;
            let mut dry_run = false;
            let mut idx = 2;
            while idx < args.len() {
                match args[idx].as_str() {
                    "--dry-run" => dry_run = true,
                    "--id" => req.id = next_arg(args, &mut idx, "--id")?.to_owned(),
                    other => return Err(format!("unknown automation run option {other:?}")),
                }
                idx += 1;
            }
            req.op = "automation.run".to_owned();
            req.payload = Some(json!({ "automation_id": id, "dry_run": dry_run }));
        }
        "pause" | "resume" => {
            let id = args
                .get(1)
                .ok_or_else(|| format!("automation {sub} requires an automation id"))?;
            req.op = "automation.pause".to_owned();
            req.payload = Some(json!({ "automation_id": id, "paused": sub == "pause" }));
        }
        "runs" => {
            let id = args
                .get(1)
                .ok_or_else(|| "automation runs requires an automation id".to_owned())?;
            req.op = "automation.runs".to_owned();
            req.payload = Some(json!({ "automation_id": id }));
        }
        "stop" => {
            let raw = args
                .get(1)
                .ok_or_else(|| "automation stop requires on or off".to_owned())?;
            req.op = "automation.global_stop".to_owned();
            req.payload = Some(json!({ "stopped": parse_bool(raw)? }));
        }
        other => return Err(format!("unknown automation subcommand {other:?}\n{USAGE}")),
    }
    Ok(())
}

pub(crate) fn parse_watch(
    args: &[String],
    req: &mut IpcRequest,
    watch_count: &mut Option<usize>,
    waybar: &mut bool,
) -> Result<(), String> {
    req.op = "subscribe".to_owned();
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--since" => {
                let raw_val = next_arg(args, &mut idx, "--since")?;
                req.since_cursor = Some(
                    raw_val
                        .parse::<u64>()
                        .map_err(|_| format!("invalid cursor {raw_val:?}"))?,
                );
            }
            "--instance" => {
                req.instance_id = Some(next_arg(args, &mut idx, "--instance")?.to_owned());
            }
            "--count" => {
                let raw_val = next_arg(args, &mut idx, "--count")?;
                *watch_count = Some(
                    raw_val
                        .parse::<usize>()
                        .map_err(|_| format!("invalid count {raw_val:?}"))?,
                );
            }
            "--waybar" => *waybar = true,
            other => return Err(format!("unknown watch option {other:?}")),
        }
        idx += 1;
    }
    Ok(())
}

pub(crate) fn parse_set_options(args: &[String], req: &mut IpcRequest) -> Result<(), String> {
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
