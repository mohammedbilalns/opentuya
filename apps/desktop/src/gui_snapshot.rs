//! Determine which parts of a rendered snapshot need to change.

use serde_json::{Map, Value};

pub fn older_than(incoming: &Value, rendered: &Value) -> bool {
    if incoming["selected_home_id"] != rendered["selected_home_id"] {
        return false;
    }
    if let (Some(incoming_instance), Some(rendered_instance)) = (
        incoming["instance_id"].as_str(),
        rendered["instance_id"].as_str(),
    ) {
        if incoming_instance != rendered_instance {
            return false;
        }
        if let (Some(incoming_cursor), Some(rendered_cursor)) =
            (incoming["cursor"].as_u64(), rendered["cursor"].as_u64())
            && incoming_cursor != rendered_cursor
        {
            return incoming_cursor < rendered_cursor;
        }
    }
    match (incoming["now_ms"].as_i64(), rendered["now_ms"].as_i64()) {
        (Some(incoming), Some(rendered)) => incoming < rendered,
        _ => false,
    }
}

pub fn same_layout(previous: &Value, next: &Value) -> bool {
    let (Some(previous), Some(next)) = (previous.as_object(), next.as_object()) else {
        return false;
    };
    same_fields(
        previous,
        next,
        &[
            "now_ms",
            "channels",
            "devices",
            "audit",
            "instance_id",
            "cursor",
        ],
    ) && rows_match(
        previous.get("channels"),
        next.get("channels"),
        &["value_json", "observed_ms", "revision"],
    ) && rows_match(
        previous.get("devices"),
        next.get("devices"),
        &["last_seen_ms"],
    )
}

fn same_fields(previous: &Map<String, Value>, next: &Map<String, Value>, ignored: &[&str]) -> bool {
    let fields = |key: &String| !ignored.contains(&key.as_str());
    previous
        .iter()
        .filter(|(key, _)| fields(key))
        .all(|(key, value)| next.get(key) == Some(value))
        && previous.keys().filter(|key| fields(key)).count()
            == next.keys().filter(|key| fields(key)).count()
}

fn rows_match(previous: Option<&Value>, next: Option<&Value>, ignored: &[&str]) -> bool {
    if previous == next {
        return true;
    }
    let (Some(previous), Some(next)) = (
        previous.and_then(Value::as_array),
        next.and_then(Value::as_array),
    ) else {
        return false;
    };
    previous.len() == next.len()
        && previous
            .iter()
            .zip(next)
            .all(|(a, b)| match (a.as_object(), b.as_object()) {
                (Some(a), Some(b)) => same_fields(a, b, ignored),
                _ => a == b,
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn observations_and_audit_do_not_require_rebuilding_pages() {
        let before = json!({
            "selected_home_id": "h1", "now_ms": 2, "audit": [],
            "instance_id": "daemon1", "cursor": 1,
            "devices": [{"id":"dev1","last_seen_ms":2}],
            "channels": [{"id":"ch1","value_json":"true","revision":1,"name":"Hall","favourite":false}]
        });
        let mut after = before.clone();
        after["now_ms"] = json!(1);
        after["cursor"] = json!(2);
        after["devices"][0]["last_seen_ms"] = json!(3);
        after["channels"][0]["value_json"] = json!("false");
        after["channels"][0]["observed_ms"] = json!(3);
        after["channels"][0]["revision"] = json!(2);
        after["audit"] = json!([{"seq":1}]);
        assert!(same_layout(&before, &after));
        assert!(older_than(&before, &after));
        assert!(!older_than(&after, &before));
        after["channels"][0]["favourite"] = json!(true);
        assert!(!same_layout(&before, &after));
        after["channels"][0]["favourite"] = json!(false);
        after["selected_home_id"] = json!("h2");
        assert!(!same_layout(&before, &after));
        assert!(!older_than(&before, &after));
    }
}
