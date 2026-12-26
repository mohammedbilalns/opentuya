//! Minimal Rustuya Tokio probe with a read-only default mode.

mod args;
mod dp;

use args::{Command, KeySource, ProbeConfig, USAGE, WriteRequest};
use dp::ObservationLog;
use rustuya::tokio::{Device, Discovery, Event, Listener, TuyaError, Version};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Duration;
use tuya_domain::trace::mask_identifier;

fn load_local_key(source: &KeySource) -> Result<Vec<u8>, String> {
    let raw = match source {
        KeySource::Env(name) => {
            env::var(name).map_err(|_| format!("local key env var {name} is not set"))?
        }
        KeySource::File(path) => fs::read_to_string(path)
            .map_err(|err| format!("failed to read key file {}: {err}", path.display()))?,
    };
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Err("local key is empty".to_owned());
    }
    Ok(trimmed.as_bytes().to_vec())
}

fn version_label(version: Version) -> &'static str {
    match version {
        Version::Auto => "auto",
        Version::V3_1 => "3.1",
        Version::V3_2 => "3.2",
        Version::V3_3 => "3.3",
        Version::V3_4 => "3.4",
        Version::V3_5 => "3.5",
    }
}

async fn run_discover(timeout: Duration) -> Result<(), String> {
    let disco = Discovery::new().map_err(|err| format!("discovery init failed: {err}"))?;
    let _ = writeln!(
        io::stdout().lock(),
        "discovering Tuya LAN devices for {}s (read-only)...",
        timeout.as_secs()
    );
    let found = disco.scan(timeout).await;
    disco.close().await;

    let mut stdout = io::stdout().lock();
    if found.is_empty() {
        let _ = writeln!(stdout, "no devices discovered");
        return Ok(());
    }
    let _ = writeln!(stdout, "discovered {} device(s):", found.len());
    for info in &found {
        let masked_id = mask_identifier(&info.id);
        let masked_product = info
            .product_key
            .as_deref()
            .map(mask_identifier)
            .unwrap_or_else(|| "none".to_owned());
        let _ = writeln!(
            stdout,
            "- id={masked_id} ip={} version={:?} product={masked_product}",
            info.ip, info.version
        );
    }
    Ok(())
}

async fn connect_device(
    cfg: &ProbeConfig,
    local_key: Vec<u8>,
) -> Result<(Device, Option<Discovery>), String> {
    let mut builder = Device::builder(cfg.device_id.clone(), local_key)
        .port(cfg.port)
        .version(cfg.version);

    let disco = if let Some(addr) = &cfg.addr {
        builder = builder.address(addr.clone());
        if matches!(cfg.version, Version::Auto) {
            let _ = writeln!(
                io::stderr().lock(),
                "note: --addr with --version auto still waits for a discovery announcement; pass --version 3.3|3.4|3.5 if broadcasts do not arrive"
            );
            let disco = Discovery::new().map_err(|err| format!("discovery init failed: {err}"))?;
            builder = builder.rediscover(&disco);
            Some(disco)
        } else {
            None
        }
    } else {
        let disco = Discovery::new().map_err(|err| format!("discovery init failed: {err}"))?;
        let dev = builder
            .discover(&disco, cfg.timeout)
            .await
            .map_err(|err| format!("discovery/connect failed: {err}"))?;
        return Ok((dev, Some(disco)));
    };

    let dev = builder
        .connect()
        .map_err(|err| format!("connect init failed: {err}"))?;
    Ok((dev, disco))
}

async fn wait_for_matching_dps(
    listener: &mut Listener,
    log: &mut ObservationLog,
    timeout: Duration,
    label: &str,
    expected: Option<(u16, bool)>,
) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return false;
        }
        match tokio::time::timeout(remaining, listener.recv()).await {
            Ok(Some(Event::Frame(msg))) if !msg.payload.is_empty() => {
                if let Some(dps) = dp::extract_dps(&msg.payload) {
                    log.record(&dps);
                    print_dps(label, &dps);
                    match expected {
                        None => return true,
                        Some((dp, val))
                            if dps.get(&dp).and_then(dp::SanitizedValue::as_bool) == Some(val) =>
                        {
                            return true;
                        }
                        Some(_) => {}
                    }
                }
            }
            Ok(Some(Event::Frame(_))) => continue,
            Ok(Some(Event::Lagged(skipped))) => {
                let _ = writeln!(
                    io::stderr().lock(),
                    "warning: listener lagged ({skipped} frames)"
                );
            }
            Ok(None) | Err(_) => return false,
        }
    }
}

fn print_dps(tag: &str, dps: &std::collections::BTreeMap<u16, dp::SanitizedValue>) {
    let mut stdout = io::stdout().lock();
    for (id, value) in dps {
        let _ = writeln!(
            stdout,
            "[{tag}] dp={id} type={} value={}",
            value.dp_type().as_str(),
            value.summary()
        );
    }
}

fn print_summary(cfg: &ProbeConfig, log: &ObservationLog) {
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "sanitized DP summary ({}):", log.entries().len());
    for (dp, obs) in log.entries() {
        let _ = writeln!(
            stdout,
            "- dp={dp} type={} updates={} off->on={} on->off={}",
            obs.dp_type.as_str(),
            obs.updates,
            obs.saw_false_to_true,
            obs.saw_true_to_false
        );
    }
    if cfg.eight_node {
        let cmp = log.compare_eight_node();
        let _ = writeln!(
            stdout,
            "eight-node check: matched={:?} missing={:?} timers={:?} master_present={} unexpected={:?}",
            cmp.matched_switches,
            cmp.missing_switches,
            cmp.timer_dps_present,
            cmp.master_dp_present,
            cmp.unexpected_dps
        );
    }
}

async fn perform_explicit_write(
    dev: &Device,
    listener: &mut Listener,
    log: &mut ObservationLog,
    write: &WriteRequest,
    timeout: Duration,
) -> Result<(), String> {
    let previous = log.last_bool(write.dp);
    dev.set_value(write.dp.to_string(), write.value)
        .await
        .map_err(|err| format!("write send failed: {err}"))?;
    if !wait_for_matching_dps(
        listener,
        log,
        timeout,
        "report",
        Some((write.dp, write.value)),
    )
    .await
    {
        return Err(format!(
            "no fresh matching report for dp={} value={} within {}s (outcome unknown; do not retry blindly)",
            write.dp,
            write.value,
            timeout.as_secs()
        ));
    }
    if write.restore
        && let Some(orig) = previous
        && orig != write.value
    {
        dev.set_value(write.dp.to_string(), orig)
            .await
            .map_err(|err| format!("restore write send failed: {err}"))?;
        if !wait_for_matching_dps(listener, log, timeout, "restore", Some((write.dp, orig))).await {
            return Err(format!(
                "restore command sent for dp={} value={orig} but confirmation timed out",
                write.dp
            ));
        }
    }
    Ok(())
}

async fn run_probe(cfg: ProbeConfig) -> Result<(), String> {
    let local_key = load_local_key(&cfg.key_source)?;
    let (dev, disco) = connect_device(&cfg, local_key).await?;

    // Subscribe before connecting/querying so initial pushes and replies cannot race.
    let mut listener = dev.listener();
    let result = async {
        match dev.wait_connected(cfg.timeout).await {
            Ok(()) => {}
            Err(TuyaError::Timeout) => return Err("connection timed out".to_owned()),
            Err(err) => return Err(format!("connection failed: {err}")),
        }
        dev.query().await.map_err(|err| format!("snapshot query failed: {err}"))?;

        let mut log = ObservationLog::default();
        if !wait_for_matching_dps(&mut listener, &mut log, cfg.timeout, "snapshot", None).await {
            let _ = writeln!(io::stderr().lock(), "warning: no DP snapshot received within timeout");
        }
        if let Some(write) = &cfg.write {
            perform_explicit_write(&dev, &mut listener, &mut log, write, cfg.timeout).await?;
        }
        if let Some(watch_dur) = cfg.watch {
            let _ = writeln!(
                io::stdout().lock(),
                "watching for {}s (Ctrl-C to stop)...",
                watch_dur.as_secs()
            );
            let deadline = tokio::time::Instant::now() + watch_dur;
            loop {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => break,
                    _ = tokio::time::sleep_until(deadline) => break,
                    ev = listener.recv() => match ev {
                        Some(Event::Frame(msg)) if !msg.payload.is_empty() => {
                            if let Some(dps) = dp::extract_dps(&msg.payload) {
                                log.record(&dps);
                                print_dps("event", &dps);
                            }
                        }
                        Some(Event::Frame(_)) => {}
                        Some(Event::Lagged(skipped)) => {
                            let _ = writeln!(io::stderr().lock(), "warning: listener lagged ({skipped} frames)");
                        }
                        None => break,
                    }
                }
            }
        }
        print_summary(&cfg, &log);
        if let Some(path) = &cfg.fixture_out {
            let fixture = log.to_sanitized_fixture(&cfg.label, version_label(cfg.version));
            let text = serde_json::to_string_pretty(&fixture)
                .map_err(|err| format!("fixture serialize failed: {err}"))?;
            fs::write(path, format!("{text}\n"))
                .map_err(|err| format!("failed to write fixture {}: {err}", path.display()))?;
        }
        Ok(())
    }
    .await;

    dev.close().await;
    if let Some(d) = disco {
        d.close().await;
    }
    result
}

#[tokio::main]
async fn main() -> ExitCode {
    let cmd = match args::parse_args(env::args()) {
        Ok(cmd) => cmd,
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "error: {err}");
            return ExitCode::from(2);
        }
    };
    let outcome = match cmd {
        Command::Help => {
            let _ = writeln!(io::stdout().lock(), "{USAGE}");
            Ok(())
        }
        Command::Discover { timeout } => run_discover(timeout).await,
        Command::Probe(cfg) => run_probe(cfg).await,
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "error: {err}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::args::{Command, parse_args};
    use super::dp::{ObservationLog, SanitizedValue, extract_dps};

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn probe_defaults_to_read_only_and_guards_writes() {
        let ro =
            parse_args(argv(&["tuya-probe", "probe", "--id", "dev_syn"])).expect("read-only args");
        assert!(matches!(ro, Command::Probe(cfg) if cfg.write.is_none()));

        assert!(
            parse_args(argv(&[
                "tuya-probe",
                "probe",
                "--id",
                "dev_syn",
                "--key",
                "secret"
            ]))
            .is_err()
        );
        assert!(
            parse_args(argv(&[
                "tuya-probe",
                "probe",
                "--id",
                "dev_syn",
                "--set-dp",
                "1",
                "--value",
                "true"
            ]))
            .is_err()
        );
        assert!(
            parse_args(argv(&[
                "tuya-probe",
                "probe",
                "--id",
                "dev_syn",
                "--set-dp",
                "13",
                "--value",
                "true",
                "--confirm-write"
            ]))
            .is_err()
        );
        assert!(
            parse_args(argv(&[
                "tuya-probe",
                "probe",
                "--id",
                "dev_syn",
                "--eight-node",
                "--set-dp",
                "7",
                "--value",
                "true",
                "--confirm-write"
            ]))
            .is_err()
        );
        assert!(
            parse_args(argv(&[
                "tuya-probe",
                "probe",
                "--id",
                "dev_syn",
                "--addr",
                "192.0.2.10",
                "--version",
                "3.4",
                "--set-dp",
                "1",
                "--value",
                "on",
                "--confirm-write",
                "--restore"
            ]))
            .is_ok()
        );
    }

    #[test]
    fn sanitizes_dps_tracks_both_directions_and_compares_eight_node() {
        let mut log = ObservationLog::default();
        let initial = extract_dps(
            br#"{"data":{"dps":{"1":false,"2":false,"3":false,"4":false,"5":false,"6":false,"7":0,"8":0,"13":false,"141":false,"171":false,"101":"secret_ssid"}}}"#,
        )
        .expect("extract snapshot");
        assert_eq!(
            initial.get(&101),
            Some(&SanitizedValue::RedactedString { len: 11 })
        );
        assert_eq!(
            initial.get(&101).map(SanitizedValue::summary).as_deref(),
            Some("string(len=11)")
        );
        log.record(&initial);

        let flip_on = extract_dps(br#"{"dps":{"141":true}}"#).expect("on");
        let flip_off = extract_dps(br#"{"dps":{"141":false}}"#).expect("off");
        log.record(&flip_on);
        log.record(&flip_off);

        let dp141 = log.entries().get(&141).expect("dp 141 recorded");
        assert!(dp141.saw_false_to_true);
        assert!(dp141.saw_true_to_false);

        let cmp = log.compare_eight_node();
        assert_eq!(cmp.matched_switches, vec![1, 2, 3, 4, 5, 6, 141, 171]);
        assert!(cmp.missing_switches.is_empty());
        assert_eq!(cmp.timer_dps_present, vec![7, 8]);
        assert!(cmp.master_dp_present);
        assert_eq!(cmp.unexpected_dps, vec![101]);

        let fixture = log.to_sanitized_fixture("synthetic_8ch", "3.4").to_string();
        assert!(!fixture.contains("secret_ssid"));
        assert!(fixture.contains("opentuya.sanitized_probe_fixture.v1"));
    }
}
