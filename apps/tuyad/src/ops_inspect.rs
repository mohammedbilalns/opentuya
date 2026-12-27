//! Live daemon handler for `device.inspect`, matching the fixture IPC response shape.

use crate::backend::DaemonCore;
use crate::ops_core::{query_channels, query_devices, selected_home_id};
use serde_json::{Value, json};
use tuya_ipc::{ErrorCode, IpcRequest, PROTOCOL_VERSION, error_frame};

pub(crate) fn device_inspect(core: &DaemonCore, req: &IpcRequest) -> Value {
    let home_id = selected_home_id(core, req);
    if !core.owns_home(&home_id) {
        return error_frame(Some(&req.id), ErrorCode::Forbidden, "home not available");
    }
    let Some(query) = req
        .device
        .as_deref()
        .or_else(|| req.payload.as_ref()?.get("device_id")?.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "missing device field",
        );
    };

    let devices = query_devices(core, &home_id);
    let device = if let Some(exact) = devices.iter().find(|d| d["id"].as_str() == Some(query)) {
        exact.clone()
    } else {
        let matches: Vec<&Value> = devices
            .iter()
            .filter(|d| {
                d["name"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(query))
            })
            .collect();
        match matches.as_slice() {
            [single] => (*single).clone(),
            [] => {
                return error_frame(
                    Some(&req.id),
                    ErrorCode::NotFound,
                    format!("device {query:?} not found"),
                );
            }
            _ => {
                return error_frame(
                    Some(&req.id),
                    ErrorCode::AmbiguousName,
                    format!("device display name {query:?} is ambiguous"),
                );
            }
        }
    };

    let dev_id = device["id"].as_str().unwrap_or_default();
    let channels: Vec<Value> = query_channels(core, &home_id, &core.owner_id)
        .into_iter()
        .filter(|ch| ch["device_id"].as_str() == Some(dev_id))
        .collect();
    let mut details = device;
    if let Some(obj) = details.as_object_mut() {
        obj.insert("home".to_owned(), Value::String(home_id));
        obj.insert("channels".to_owned(), Value::Array(channels));
    }

    json!({
        "v": PROTOCOL_VERSION,
        "event": "device.inspect",
        "id": req.id,
        "device": details,
    })
}
