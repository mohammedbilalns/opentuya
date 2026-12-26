//! Fails if example identifiers or trace output contain configured test secrets.

use std::env;
use tuya_domain::{
    ChannelId, DeviceId, FakeAdapter, FakeClock, PropertyValue, RequestId, fixtures, trace,
};

const DEFAULT_TEST_SECRETS: [&str; 3] = [
    "canary_local_key_0001",
    "canary_cloud_token_0002",
    "canary_invite_secret_0003",
];

fn configured_test_secrets() -> Vec<String> {
    let mut secrets: Vec<String> = DEFAULT_TEST_SECRETS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    if let Ok(extra) = env::var("TUYAD_TEST_SECRETS") {
        for item in extra.split(',') {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                secrets.push(trimmed.to_owned());
            }
        }
    }
    secrets
}

fn find_leaked_secret_index(haystack: &str, secrets: &[&str]) -> Option<usize> {
    secrets
        .iter()
        .position(|secret| !secret.is_empty() && haystack.contains(secret))
}

fn assert_no_secret_leak(label: &str, content: &str, secrets: &[&str]) {
    if let Some(idx) = find_leaked_secret_index(content, secrets) {
        panic!("configured test secret[{idx}] leaked in {label}");
    }
}

#[test]
fn example_identifiers_and_trace_output_exclude_test_secrets() {
    let owned_secrets = configured_test_secrets();
    let secrets: Vec<&str> = owned_secrets.iter().map(String::as_str).collect();

    let owner = fixtures::synthetic_owner().expect("owner fixture");
    assert_no_secret_leak("owner", &format!("{owner:?}"), &secrets);

    let home = fixtures::synthetic_home().expect("home fixture");
    assert_no_secret_leak("home", &format!("{home:?}"), &secrets);

    let devices = fixtures::all_devices().expect("device fixtures");
    for device in &devices {
        assert_no_secret_leak("device.id", device.id().as_str(), &secrets);
        assert_no_secret_leak("device.home_id", device.home_id().as_str(), &secrets);
        assert_no_secret_leak("device.vendor_id", device.vendor_id(), &secrets);
        if let Some(product_id) = device.product_id() {
            assert_no_secret_leak("device.product_id", product_id, &secrets);
        }
        assert_no_secret_leak("device.name", device.name().as_str(), &secrets);
        for channel in device.channels() {
            assert_no_secret_leak("channel.id", channel.id().as_str(), &secrets);
            assert_no_secret_leak("channel.name", channel.name().as_str(), &secrets);
        }

        let dev_trace = trace::format_device_trace(device, &secrets);
        assert_no_secret_leak("device_trace", &dev_trace, &secrets);
        assert!(
            !dev_trace.contains(device.vendor_id()),
            "device trace must mask raw vendor_id"
        );
    }

    let clock = FakeClock::new(fixtures::FIXTURE_EPOCH_MS);
    let mut adapter = FakeAdapter::new(clock.clone(), devices);
    let dev_id = DeviceId::new("dev_syn_eight").expect("device id");
    let ch_id = ChannelId::new("ch_syn_eight_1").expect("channel id");
    let req_id = RequestId::new("req_syn_trace_1").expect("request id");

    adapter
        .configure_duplicate_count(&dev_id, 1)
        .expect("duplicates");
    adapter
        .send_write(&req_id, &dev_id, &ch_id, PropertyValue::Bool(true))
        .expect("write");
    clock.advance_ms(100);
    for event in adapter.drain_ready() {
        let line = trace::format_event_trace(&event, &secrets);
        assert_no_secret_leak("event_trace", &line, &secrets);
    }

    // Even if raw diagnostics accidentally include a secret, trace formatting must redact it.
    let raw_detail = format!("transport note: {}", secrets[0]);
    let cmd_trace = trace::format_command_trace(&req_id, &dev_id, &ch_id, &raw_detail, &secrets);
    assert_no_secret_leak("command_trace", &cmd_trace, &secrets);
    assert!(cmd_trace.contains("[REDACTED]"));
}

#[test]
fn leak_detector_catches_canary_secret() {
    let owned_secrets = configured_test_secrets();
    let secrets: Vec<&str> = owned_secrets.iter().map(String::as_str).collect();
    let leaked_sample = format!("id={}", secrets[0]);
    assert_eq!(find_leaked_secret_index(&leaked_sample, &secrets), Some(0));
}
