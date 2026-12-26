//! CLI argument parsing for the read-only-by-default Rustuya probe.

use rustuya::tokio::Version;
use std::path::PathBuf;
use std::time::Duration;

pub const DEFAULT_KEY_ENV: &str = "TUYA_LOCAL_KEY";
pub const DEFAULT_PORT: u16 = 6668;
pub const DEFAULT_SCAN_SECS: u64 = 6;
pub const DEFAULT_TIMEOUT_SECS: u64 = 10;

pub const USAGE: &str = "\
usage:
  tuya-probe discover [--seconds N]
  tuya-probe probe --id DEVICE_ID [--addr IP] [--port PORT] [--version auto|3.1|3.2|3.3|3.4|3.5]
                   [--key-env VAR | --key-file PATH] [--timeout N] [--watch SECS]
                   [--eight-node] [--label NAME] [--fixture-out PATH]
                   [--set-dp DP --value true|false --confirm-write [--restore] [--allow-master]]

Notes:
  - Read-only by default. Supplying --set-dp/--value requires --confirm-write.
  - Local keys are read from TUYA_LOCAL_KEY (or --key-env / --key-file), never from CLI args.
  - DP 13 (master) stays disabled unless --allow-master is also specified.
  - With --eight-node, timer DPs 7 and 8 are rejected for writes.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Discover { timeout: Duration },
    Probe(ProbeConfig),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    Env(String),
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteRequest {
    pub dp: u16,
    pub value: bool,
    pub restore: bool,
    pub allow_master: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeConfig {
    pub device_id: String,
    pub addr: Option<String>,
    pub port: u16,
    pub version: Version,
    pub key_source: KeySource,
    pub timeout: Duration,
    pub watch: Option<Duration>,
    pub eight_node: bool,
    pub label: String,
    pub fixture_out: Option<PathBuf>,
    pub write: Option<WriteRequest>,
}

pub fn parse_args(raw: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let args: Vec<String> = raw.into_iter().skip(1).collect();
    let Some(first) = args.first() else {
        return Ok(Command::Help);
    };
    match first.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "discover" => parse_discover(&args[1..]),
        "probe" => parse_probe(&args[1..]),
        other => Err(format!("unknown subcommand {other:?}\n{USAGE}")),
    }
}

fn parse_discover(args: &[String]) -> Result<Command, String> {
    let mut secs = DEFAULT_SCAN_SECS;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--seconds" => {
                secs = parse_u64(next_val(args, &mut idx, "--seconds")?, "--seconds")?;
            }
            "-h" | "--help" => return Ok(Command::Help),
            other => return Err(format!("unknown discover option {other:?}")),
        }
        idx += 1;
    }
    Ok(Command::Discover {
        timeout: Duration::from_secs(secs.max(1)),
    })
}

fn parse_probe(args: &[String]) -> Result<Command, String> {
    let mut device_id: Option<String> = None;
    let mut addr: Option<String> = None;
    let mut port = DEFAULT_PORT;
    let mut version = Version::Auto;
    let mut key_source: Option<KeySource> = None;
    let mut timeout_secs = DEFAULT_TIMEOUT_SECS;
    let mut watch_secs: Option<u64> = None;
    let mut eight_node = false;
    let mut label = "module_sample".to_owned();
    let mut fixture_out: Option<PathBuf> = None;
    let mut set_dp: Option<u16> = None;
    let mut set_value: Option<bool> = None;
    let mut confirm_write = false;
    let mut restore = false;
    let mut allow_master = false;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--id" => device_id = Some(next_val(args, &mut idx, "--id")?.to_owned()),
            "--addr" => addr = Some(next_val(args, &mut idx, "--addr")?.to_owned()),
            "--port" => port = parse_u16(next_val(args, &mut idx, "--port")?, "--port")?,
            "--version" => version = parse_version(next_val(args, &mut idx, "--version")?)?,
            "--key" => {
                return Err(
                    "passing local key on the command line is disallowed; use --key-env or --key-file"
                        .to_owned(),
                );
            }
            "--key-env" => {
                key_source = Some(KeySource::Env(
                    next_val(args, &mut idx, "--key-env")?.to_owned(),
                ));
            }
            "--key-file" => {
                key_source = Some(KeySource::File(PathBuf::from(next_val(
                    args,
                    &mut idx,
                    "--key-file",
                )?)));
            }
            "--timeout" => {
                timeout_secs = parse_u64(next_val(args, &mut idx, "--timeout")?, "--timeout")?;
            }
            "--watch" => {
                watch_secs = Some(parse_u64(next_val(args, &mut idx, "--watch")?, "--watch")?);
            }
            "--eight-node" => eight_node = true,
            "--label" => label = next_val(args, &mut idx, "--label")?.to_owned(),
            "--fixture-out" => {
                fixture_out = Some(PathBuf::from(next_val(args, &mut idx, "--fixture-out")?));
            }
            "--set-dp" => {
                set_dp = Some(parse_u16(
                    next_val(args, &mut idx, "--set-dp")?,
                    "--set-dp",
                )?)
            }
            "--value" => set_value = Some(parse_bool(next_val(args, &mut idx, "--value")?)?),
            "--confirm-write" => confirm_write = true,
            "--restore" => restore = true,
            "--allow-master" => allow_master = true,
            "-h" | "--help" => return Ok(Command::Help),
            other => return Err(format!("unknown probe option {other:?}")),
        }
        idx += 1;
    }

    let device_id = device_id.ok_or_else(|| "missing required --id".to_owned())?;
    if device_id.trim().is_empty() {
        return Err("--id must not be empty".to_owned());
    }
    let write = build_write_request(
        set_dp,
        set_value,
        confirm_write,
        restore,
        allow_master,
        eight_node,
    )?;

    Ok(Command::Probe(ProbeConfig {
        device_id,
        addr,
        port,
        version,
        key_source: key_source.unwrap_or_else(|| KeySource::Env(DEFAULT_KEY_ENV.to_owned())),
        timeout: Duration::from_secs(timeout_secs.max(1)),
        watch: watch_secs.map(Duration::from_secs),
        eight_node,
        label,
        fixture_out,
        write,
    }))
}

fn build_write_request(
    set_dp: Option<u16>,
    set_value: Option<bool>,
    confirm_write: bool,
    restore: bool,
    allow_master: bool,
    eight_node: bool,
) -> Result<Option<WriteRequest>, String> {
    match (set_dp, set_value) {
        (None, None) => {
            if confirm_write || restore || allow_master {
                return Err(
                    "--confirm-write/--restore/--allow-master require --set-dp and --value"
                        .to_owned(),
                );
            }
            Ok(None)
        }
        (Some(dp), Some(value)) => {
            if !confirm_write {
                return Err(
                    "refusing live write in read-only mode; pass --confirm-write to authorize a single explicit change"
                        .to_owned(),
                );
            }
            if dp == 0 {
                return Err("--set-dp must be greater than 0".to_owned());
            }
            if dp == 13 && !allow_master {
                return Err(
                    "refusing write to DP 13 (master control); keep disabled during individual tests or pass --allow-master"
                        .to_owned(),
                );
            }
            if eight_node && matches!(dp, 7 | 8) {
                return Err(format!(
                    "refusing write to DP {dp}: candidate timer property on eight-node model"
                ));
            }
            Ok(Some(WriteRequest {
                dp,
                value,
                restore,
                allow_master,
            }))
        }
        _ => Err("--set-dp and --value must be provided together".to_owned()),
    }
}

fn next_val<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, String> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn parse_u64(raw: &str, flag: &str) -> Result<u64, String> {
    raw.parse::<u64>()
        .map_err(|_| format!("invalid integer for {flag}: {raw:?}"))
}

fn parse_u16(raw: &str, flag: &str) -> Result<u16, String> {
    raw.parse::<u16>()
        .map_err(|_| format!("invalid port/dp for {flag}: {raw:?}"))
}

fn parse_bool(raw: &str) -> Result<bool, String> {
    match raw {
        "true" | "on" | "1" => Ok(true),
        "false" | "off" | "0" => Ok(false),
        other => Err(format!(
            "invalid boolean value {other:?}; use true or false"
        )),
    }
}

fn parse_version(raw: &str) -> Result<Version, String> {
    match raw {
        "auto" => Ok(Version::Auto),
        "3.1" => Ok(Version::V3_1),
        "3.2" => Ok(Version::V3_2),
        "3.3" => Ok(Version::V3_3),
        "3.4" => Ok(Version::V3_4),
        "3.5" => Ok(Version::V3_5),
        other => Err(format!(
            "unsupported protocol version {other:?}; use auto, 3.1, 3.2, 3.3, 3.4, or 3.5"
        )),
    }
}
