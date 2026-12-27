//! Command-line argument parsing and help text for `tuyactl`.

use crate::cli_ops::{parse_automation, parse_set_options, parse_watch};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use tuya_ipc::{IpcRequest, PROTOCOL_VERSION};

pub const USAGE: &str = "\
usage:
  tuyactl [options] list [all|homes|rooms|devices|channels|groups|automations]
  tuyactl [options] discover
  tuyactl [options] status
  tuyactl [options] home list
  tuyactl [options] room list
  tuyactl [options] device list
  tuyactl [options] device inspect <DEVICE>
  tuyactl [options] channel list
  tuyactl [options] channel set <CHANNEL> <on|off> [--expected-revision N] [--id REQ_ID]
  tuyactl [options] group list
  tuyactl [options] group set <GROUP> <on|off> [--id REQ_ID]
  tuyactl [options] automation list
  tuyactl [options] automation preview <AUTOMATION>
  tuyactl [options] automation run <AUTOMATION> [--dry-run] [--id REQ_ID]
  tuyactl [options] automation pause <AUTOMATION>
  tuyactl [options] automation resume <AUTOMATION>
  tuyactl [options] automation runs <AUTOMATION>
  tuyactl [options] automation stop <on|off>
  tuyactl [options] watch [--since CURSOR] [--instance ID] [--count N] [--waybar]
  tuyactl -h | --help | --version | --fixtures

options:
  --socket PATH    Override the daemon Unix socket path
  --home HOME      Select home ID (required by channel set and group set)
  --json           Print raw JSON output
  -h, --help       Show this help message

exit codes:
  0  confirmed success
  1  execution failure
  2  invalid input (including ambiguous display names)
  3  partial or uncertain outcome";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListScope {
    All,
    Homes,
    Rooms,
    Devices,
    Channels,
    Groups,
    Automations,
}

impl ListScope {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "all" => Ok(Self::All),
            "home" | "homes" => Ok(Self::Homes),
            "room" | "rooms" => Ok(Self::Rooms),
            "device" | "devices" => Ok(Self::Devices),
            "channel" | "channels" => Ok(Self::Channels),
            "group" | "groups" => Ok(Self::Groups),
            "automation" | "automations" | "scene" | "scenes" => Ok(Self::Automations),
            other => Err(format!(
                "unknown list target {other:?}; use all, homes, rooms, devices, channels, groups, or automations"
            )),
        }
    }

    pub fn snapshot_key(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Homes => Some("homes"),
            Self::Rooms => Some("rooms"),
            Self::Devices => Some("devices"),
            Self::Channels => Some("channels"),
            Self::Groups => Some("groups"),
            Self::Automations => Some("automations"),
        }
    }
}

pub struct CliCommand {
    pub socket: Option<PathBuf>,
    pub json: bool,
    pub request: IpcRequest,
    pub list_scope: Option<ListScope>,
    pub watch_count: Option<usize>,
    pub waybar: bool,
}

pub enum ParseOutcome {
    Help,
    Version,
    Fixtures,
    Ipc(Box<CliCommand>),
}

pub fn parse_cli(raw: impl IntoIterator<Item = String>) -> Result<ParseOutcome, String> {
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
    let mut list_scope = None;
    let mut watch_count = None;
    let mut waybar = false;

    match cmd {
        "list" => {
            if rest.len() > 2 {
                return Err(format!("too many arguments for list\n{USAGE}"));
            }
            let scope = match rest.get(1).map(String::as_str) {
                Some(target) => ListScope::parse(target)?,
                None => ListScope::All,
            };
            req.op = "ui.snapshot".to_owned();
            list_scope = Some(scope);
        }
        "discover" => req.op = "discover".to_owned(),
        "status" => req.op = "status".to_owned(),
        "home" if rest.get(1).map(String::as_str) == Some("list") => {
            req.op = "ui.snapshot".to_owned();
            list_scope = Some(ListScope::Homes);
        }
        "room" if rest.get(1).map(String::as_str) == Some("list") => {
            req.op = "ui.snapshot".to_owned();
            list_scope = Some(ListScope::Rooms);
        }
        "device" if rest.get(1).map(String::as_str) == Some("list") => {
            req.op = "ui.snapshot".to_owned();
            list_scope = Some(ListScope::Devices);
        }
        "device" if rest.get(1).map(String::as_str) == Some("inspect") => {
            let dev = rest
                .get(2)
                .ok_or_else(|| "device inspect requires a device id or name".to_owned())?;
            req.op = "device.inspect".to_owned();
            req.device = Some(dev.clone());
        }
        "channel" if rest.get(1).map(String::as_str) == Some("list") => {
            req.op = "ui.snapshot".to_owned();
            list_scope = Some(ListScope::Channels);
        }
        "channel" if rest.get(1).map(String::as_str) == Some("set") => {
            let ch = rest
                .get(2)
                .ok_or_else(|| "channel set requires a channel id".to_owned())?;
            let val = rest
                .get(3)
                .ok_or_else(|| "channel set requires on or off".to_owned())?;
            req.op = "channel.set".to_owned();
            req.channel = Some(ch.clone());
            req.value = Some(parse_bool(val)?);
            parse_set_options(&rest[4..], &mut req)?;
        }
        "group" if rest.get(1).map(String::as_str) == Some("list") => {
            req.op = "ui.snapshot".to_owned();
            list_scope = Some(ListScope::Groups);
        }
        "group" if rest.get(1).map(String::as_str) == Some("set") => {
            let grp = rest
                .get(2)
                .ok_or_else(|| "group set requires a group id".to_owned())?;
            let val = rest
                .get(3)
                .ok_or_else(|| "group set requires on or off".to_owned())?;
            req.op = "group.set".to_owned();
            req.group = Some(grp.clone());
            req.value = Some(parse_bool(val)?);
            parse_set_options(&rest[4..], &mut req)?;
        }
        "automation" => parse_automation(&rest[1..], &mut req, &mut list_scope)?,
        "watch" => parse_watch(&rest[1..], &mut req, &mut watch_count, &mut waybar)?,
        other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
    }

    Ok(ParseOutcome::Ipc(Box::new(CliCommand {
        socket,
        json,
        request: req,
        list_scope,
        watch_count,
        waybar,
    })))
}

pub(crate) fn parse_bool(raw: &str) -> Result<bool, String> {
    match raw {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        other => Err(format!("invalid state {other:?}; use on or off")),
    }
}

pub(crate) fn next_arg<'a>(
    args: &'a [String],
    idx: &mut usize,
    flag: &str,
) -> Result<&'a str, String> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn default_req_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("req_{prefix}_{nanos}")
}
