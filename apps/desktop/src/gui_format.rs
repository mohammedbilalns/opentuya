//! Pure value formatters for switch states, group results, and removal previews.

use crate::gui_helpers::{i, s};
use serde_json::Value;

pub fn parse_observation_summary(value_json: Option<&str>) -> (Option<bool>, String) {
    let Some(raw) = value_json else {
        return (None, "Unknown".to_owned());
    };
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return (None, "Unknown".to_owned());
    };
    if let Some(flag) = val.as_bool() {
        return (Some(flag), if flag { "On" } else { "Off" }.to_owned());
    }
    match val.get("type").and_then(Value::as_str) {
        Some("bool") => {
            let flag = val.get("value").and_then(Value::as_bool);
            let txt = match flag {
                Some(true) => "On",
                Some(false) => "Off",
                None => "Unknown",
            };
            (flag, txt.to_owned())
        }
        Some("integer") => (
            None,
            format!(
                "number: {}",
                val.get("value").and_then(Value::as_i64).unwrap_or(0)
            ),
        ),
        Some("text") => (None, "text status".to_owned()),
        _ => (None, "Unknown".to_owned()),
    }
}

pub fn is_bool_channel(ch: &Value) -> bool {
    parse_observation_summary(ch.get("value_json").and_then(Value::as_str))
        .0
        .is_some()
}

pub fn format_group_summary(data: &Value) -> String {
    let count = |k: &str| data.get(k).and_then(Value::as_array).map_or(0, Vec::len);
    format!(
        "Confirmed: {}\nOffline / unavailable: {}\nFailed: {}\nUnknown: {}",
        count("confirmed"),
        count("unavailable"),
        count("failed"),
        count("unknown")
    )
}

pub fn format_removal_summary(data: &Value) -> String {
    let groups = data
        .get("affected_groups")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    format!(
        "Device: {} ({})\nChannels removed locally: {}\nGroups affected: {}\nGuest grants affected: {}\nSchedules affected: {}\n\nSmart Life pairing is preserved.",
        s(data, "name"),
        s(data, "masked_vendor_id"),
        i(data, "channel_count").unwrap_or(0),
        groups,
        i(data, "affected_grants").unwrap_or(0),
        i(data, "affected_schedules").unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_plain_and_typed_observations() {
        assert_eq!(
            parse_observation_summary(Some("true")),
            (Some(true), "On".to_owned())
        );
        assert_eq!(
            parse_observation_summary(Some(r#"{"type":"bool","value":false}"#)),
            (Some(false), "Off".to_owned())
        );
        assert_eq!(
            parse_observation_summary(Some(r#"{"type":"integer","value":7}"#)),
            (None, "number: 7".to_owned())
        );
        assert_eq!(
            parse_observation_summary(Some("not-json")),
            (None, "Unknown".to_owned())
        );
        assert_eq!(parse_observation_summary(None).0, None);
    }

    #[test]
    fn identifies_bool_channels_and_formats_summaries() {
        let bool_ch = json!({ "value_json": r#"{"type":"bool","value":true}"# });
        let int_ch = json!({ "value_json": r#"{"type":"integer","value":3}"# });
        assert!(is_bool_channel(&bool_ch));
        assert!(!is_bool_channel(&int_ch));

        let group = json!({
            "confirmed": [1, 2],
            "unavailable": [3],
            "failed": [],
            "unknown": [4, 5, 6],
        });
        assert_eq!(
            format_group_summary(&group),
            "Confirmed: 2\nOffline / unavailable: 1\nFailed: 0\nUnknown: 3"
        );

        let removal = json!({
            "name": "Porch",
            "masked_vendor_id": "v***1",
            "channel_count": 3,
            "affected_groups": ["Evening"],
            "affected_grants": 2,
            "affected_schedules": 1,
        });
        let summary = format_removal_summary(&removal);
        assert!(summary.contains("Device: Porch (v***1)"));
        assert!(summary.contains("Channels removed locally: 3"));
        assert!(summary.contains("Groups affected: 1"));
        assert!(summary.contains("Guest grants affected: 2"));
        assert!(summary.contains("Schedules affected: 1"));
        assert!(summary.contains("Smart Life pairing is preserved."));
    }
}
