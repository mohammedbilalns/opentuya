//! Trace formatting and secret redaction helpers.

use crate::adapter_event::DeviceEvent;
use crate::id::{ChannelId, DeviceId, RequestId};
use crate::model::{ChannelKind, Device};

const REDACTED: &str = "[REDACTED]";

/// Replace every non-empty configured secret occurrence with `[REDACTED]`.
///
/// Secrets are applied longest-first so shorter substrings do not leave fragments.
pub fn redact_secrets(input: &str, secrets: &[&str]) -> String {
    let mut ordered: Vec<&str> = secrets.iter().copied().filter(|s| !s.is_empty()).collect();
    ordered.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out = input.to_owned();
    for secret in ordered {
        if out.contains(secret) {
            out = out.replace(secret, REDACTED);
        }
    }
    out
}

/// Mask a vendor or external identifier, keeping at most the trailing 4 characters.
pub fn mask_identifier(raw: &str) -> String {
    let count = raw.chars().count();
    if count <= 4 {
        return "***".to_owned();
    }
    let tail: String = raw.chars().skip(count - 4).collect();
    format!("***{tail}")
}

/// Format a single-line redacted diagnostic trace for a device.
pub fn format_device_trace(device: &Device, secrets: &[&str]) -> String {
    let switch_count = device
        .channels()
        .iter()
        .filter(|ch| ch.kind() == ChannelKind::Switch)
        .count();
    let line = format!(
        "device={} vendor={} state={:?} channels={} switches={}",
        device.id(),
        mask_identifier(device.vendor_id()),
        device.state(),
        device.channels().len(),
        switch_count
    );
    redact_secrets(&line, secrets)
}

/// Format a single-line redacted diagnostic trace for a [`DeviceEvent`].
pub fn format_event_trace(event: &DeviceEvent, secrets: &[&str]) -> String {
    let line = match event {
        DeviceEvent::Reported {
            event_id,
            device_id,
            channel_id,
            dp,
            value,
            observed_ms,
        } => format!(
            "event=reported id={event_id} device={device_id} channel={channel_id} dp={dp} value={value:?} observed_ms={observed_ms}"
        ),
        DeviceEvent::ConnectionChanged {
            event_id,
            device_id,
            state,
            at_ms,
        } => format!(
            "event=connection id={event_id} device={device_id} state={state:?} at_ms={at_ms}"
        ),
    };
    redact_secrets(&line, secrets)
}

/// Format a single-line redacted command trace entry.
pub fn format_command_trace(
    request_id: &RequestId,
    device_id: &DeviceId,
    channel_id: &ChannelId,
    detail: &str,
    secrets: &[&str],
) -> String {
    let line =
        format!("command req={request_id} device={device_id} channel={channel_id} detail={detail}");
    redact_secrets(&line, secrets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_longest_secret_first_and_masks_identifiers() {
        let secrets = ["tok", "tok_secret_value"];
        assert_eq!(
            redact_secrets("auth=tok_secret_value", &secrets),
            "auth=[REDACTED]"
        );
        assert_eq!(mask_identifier("syn_vendor_eight_0001"), "***0001");
        assert_eq!(mask_identifier("abcd"), "***");
    }
}
