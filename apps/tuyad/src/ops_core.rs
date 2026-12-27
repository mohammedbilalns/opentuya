//! Core IPC handlers: snapshot, homes, rooms, devices, import, verify, groups, and profiles.

use crate::backend::{DaemonCore, compiled_features, now_ms, ok_frame};
use rusqlite::params;
use serde_json::{Value, json};
use tuya_domain::trace::mask_identifier;
use tuya_domain::{ChannelId, DeviceId, DisplayName, HomeId, UserId};
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};
use tuya_profiles::inspect_profile;
use tuya_storage::{
    ImportOutcome, LocalKey, ThemeMode, UserPreferences, assign_channel_room_and_label,
    create_group, create_room, enroll_import, get_user_preferences, parse_tinytuya_export,
    preview_device_removal, remove_device_local, remove_favourite, remove_room, rename_room,
    replace_device_key, save_user_preferences, set_channel_cloud_verified,
    set_channel_lan_verified, set_favourite, suggest_group_channels,
};

fn str_field<'a>(req: &'a IpcRequest, key: &str) -> Option<&'a str> {
    req.payload.as_ref()?.get(key)?.as_str()
}

fn parse_home(req: &IpcRequest, fallback: &str) -> Result<HomeId, (ErrorCode, String)> {
    let raw = req
        .home
        .as_deref()
        .or_else(|| str_field(req, "home_id"))
        .unwrap_or(fallback);
    HomeId::new(raw.to_owned()).map_err(|e| (ErrorCode::InvalidValue, e.to_string()))
}

pub fn ui_snapshot(core: &DaemonCore, req: &IpcRequest) -> Value {
    let homes = query_homes(core);
    let selected = select_home_from(&core.default_home_id, req, &homes);
    if !homes.iter().any(|h| h["id"] == selected) {
        return error_frame(Some(&req.id), ErrorCode::Forbidden, "home not available");
    }
    ok_frame(&req.id, build_snapshot(core, &selected, homes))
}

pub(crate) fn snapshot_data(core: &DaemonCore, selected: &str) -> Value {
    build_snapshot(core, selected, query_homes(core))
}

fn build_snapshot(core: &DaemonCore, selected: &str, homes: Vec<Value>) -> Value {
    let now = now_ms();
    let (instance_id, cursor) = core.events.revision(selected);

    let rooms = query_rooms(core, selected);
    let devices = query_devices(core, selected);
    let channels = query_channels(core, selected, &core.owner_id);
    let groups = query_groups(core, selected);
    let members = query_members(core, selected);
    let automations = query_automations(core, selected);
    let audit = query_audit(core, selected);
    let prefs = UserId::new(core.owner_id.clone())
        .ok()
        .and_then(|uid| get_user_preferences(&core.conn, &uid).ok().flatten())
        .map(|p| {
            json!({
                "theme": p.theme.as_str(),
                "high_contrast": p.high_contrast,
                "last_home_id": p.last_home_id.map(|h| h.as_str().to_owned()),
            })
        })
        .unwrap_or_else(
            || json!({ "theme": "system", "high_contrast": false, "last_home_id": null }),
        );
    let cloud_accounts: Vec<Value> = core
        .cloud_accounts
        .iter()
        .map(|a| json!({ "id": a.id, "provider": a.provider, "region": a.region, "label": a.label, "status": "unavailable" }))
        .collect();

    json!({
            "owner_id": core.owner_id,
            "selected_home_id": selected,
            "instance_id": instance_id,
            "cursor": cursor,
            "db_path": core.db_path,
            "features": compiled_features(),
            "global_automation_stop": core.automation_engine.is_global_stopped(),
            "now_ms": now,
            "homes": homes,
            "rooms": rooms,
            "devices": devices,
            "channels": channels,
            "groups": groups,
            "members": members,
            "automations": automations,
            "audit": audit,
            "preferences": prefs,
            "cloud_accounts": cloud_accounts,
    })
}

pub(crate) fn selected_home_id(core: &DaemonCore, req: &IpcRequest) -> String {
    select_home_from(&core.default_home_id, req, &query_homes(core))
}

fn select_home_from(default_home_id: &str, req: &IpcRequest, homes: &[Value]) -> String {
    req.home
        .as_deref()
        .or_else(|| str_field(req, "home_id"))
        .map(str::to_owned)
        .or_else(|| {
            homes
                .first()
                .and_then(|h| h["id"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| default_home_id.to_owned())
}

pub fn home_create(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Some(name) = str_field(req, "name")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "home name required");
    };
    let tz = str_field(req, "timezone").unwrap_or("UTC").trim();
    core.seq += 1;
    let id = format!("h_{}_{}", now_ms(), core.seq);
    if let Err(e) = core.conn.execute(
        "INSERT INTO homes (id, name, timezone, owner_id) VALUES (?1, ?2, ?3, ?4);",
        params![id, name, tz, core.owner_id],
    ) {
        return error_frame(Some(&req.id), ErrorCode::InternalError, e.to_string());
    }
    ok_frame(&req.id, json!({ "id": id, "name": name, "timezone": tz }))
}

pub fn home_rename(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(name) = str_field(req, "name")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "home name required");
    };
    if let Err(e) = core.conn.execute(
        "UPDATE homes SET name = ?1 WHERE id = ?2;",
        params![name, home_id.as_str()],
    ) {
        return error_frame(Some(&req.id), ErrorCode::InternalError, e.to_string());
    }
    ok_frame(&req.id, json!({ "id": home_id.as_str(), "name": name }))
}

pub fn prefs_save(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(uid) = UserId::new(core.owner_id.clone()) else {
        return error_frame(Some(&req.id), ErrorCode::InternalError, "invalid owner id");
    };
    let theme = match str_field(req, "theme").unwrap_or("system") {
        "light" => ThemeMode::Light,
        "dark" => ThemeMode::Dark,
        _ => ThemeMode::System,
    };
    let high_contrast = req
        .payload
        .as_ref()
        .and_then(|p| p.get("high_contrast"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let last_home_id = str_field(req, "last_home_id").and_then(|s| HomeId::new(s.to_owned()).ok());
    let prefs = UserPreferences {
        user_id: uid,
        theme,
        high_contrast,
        last_home_id,
        updated_ms: u64::try_from(now_ms().max(0)).unwrap_or(0),
    };
    if let Err(e) = save_user_preferences(&core.conn, &prefs) {
        return error_frame(Some(&req.id), ErrorCode::InternalError, e.to_string());
    }
    ok_frame(&req.id, json!({ "saved": true }))
}

pub fn favourite_set(core: &mut DaemonCore, req: &IpcRequest, add: bool) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(ch_raw) = req
        .channel
        .as_deref()
        .or_else(|| str_field(req, "channel_id"))
    else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "channel_id required",
        );
    };
    let (Ok(uid), Ok(ch_id)) = (
        UserId::new(core.owner_id.clone()),
        ChannelId::new(ch_raw.to_owned()),
    ) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid id");
    };
    let res = if add {
        set_favourite(&core.conn, &home_id, &uid, &ch_id, now_ms())
    } else {
        remove_favourite(&core.conn, &home_id, &uid, &ch_id)
    };
    match res {
        Ok(()) => ok_frame(&req.id, json!({ "favourite": add })),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InternalError, e.to_string()),
    }
}

pub fn room_create(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(name_raw) = str_field(req, "name") else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "room name required");
    };
    let Ok(name) = DisplayName::new(name_raw) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid room name");
    };
    core.seq += 1;
    let id = format!("rm_{}_{}", now_ms(), core.seq);
    match create_room(&core.conn, &home_id, &id, &name) {
        Ok(room) => ok_frame(
            &req.id,
            json!({ "id": room.id, "name": room.name.as_str() }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InvalidValue, e.to_string()),
    }
}

pub fn room_rename(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let (Some(room_id), Some(name_raw)) = (str_field(req, "room_id"), str_field(req, "name"))
    else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "room_id and name required",
        );
    };
    let Ok(name) = DisplayName::new(name_raw) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid room name");
    };
    match rename_room(&core.conn, &home_id, room_id, &name) {
        Ok(()) => ok_frame(&req.id, json!({ "id": room_id, "name": name.as_str() })),
        Err(e) => error_frame(Some(&req.id), ErrorCode::NotFound, e.to_string()),
    }
}

pub fn room_remove(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(room_id) = str_field(req, "room_id") else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "room_id required");
    };
    match remove_room(&mut core.conn, &home_id, room_id) {
        Ok(()) => ok_frame(&req.id, json!({ "removed": room_id })),
        Err(e) => error_frame(Some(&req.id), ErrorCode::NotFound, e.to_string()),
    }
}

pub fn channel_assign(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let (Some(ch_raw), Some(label_raw)) = (str_field(req, "channel_id"), str_field(req, "label"))
    else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "channel_id and label required",
        );
    };
    let room_id = str_field(req, "room_id").filter(|s| !s.is_empty());
    let (Ok(ch_id), Ok(label)) = (
        ChannelId::new(ch_raw.to_owned()),
        DisplayName::new(label_raw),
    ) else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "invalid channel id or label",
        );
    };
    match assign_channel_room_and_label(&core.conn, &home_id, &ch_id, room_id, &label) {
        Ok(()) => ok_frame(&req.id, json!({ "updated": true })),
        Err(e) => error_frame(Some(&req.id), ErrorCode::NotFound, e.to_string()),
    }
}

pub fn channel_verify(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(ch_raw) = str_field(req, "channel_id") else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "channel_id required",
        );
    };
    let Ok(ch_id) = ChannelId::new(ch_raw.to_owned()) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid channel id");
    };
    if let Some(kind) = str_field(req, "kind") {
        if !matches!(kind, "switch" | "master_switch" | "unknown" | "meter") {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "invalid channel kind",
            );
        }
        if let Err(e) = core.conn.execute(
            "UPDATE channels SET kind = ?1 WHERE home_id = ?2 AND id = ?3;",
            params![kind, home_id.as_str(), ch_id.as_str()],
        ) {
            return error_frame(Some(&req.id), ErrorCode::InternalError, e.to_string());
        }
    }
    if let Some(lan_v) = req
        .payload
        .as_ref()
        .and_then(|p| p.get("lan_verified"))
        .and_then(Value::as_bool)
        && let Err(e) = set_channel_lan_verified(&core.conn, &home_id, &ch_id, lan_v)
    {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, e.to_string());
    }
    if let Some(cloud_v) = req
        .payload
        .as_ref()
        .and_then(|p| p.get("cloud_verified"))
        .and_then(Value::as_bool)
        && let Err(e) = set_channel_cloud_verified(&core.conn, &home_id, &ch_id, cloud_v)
    {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, e.to_string());
    }
    ok_frame(
        &req.id,
        json!({ "channel_id": ch_id.as_str(), "updated": true }),
    )
}

pub fn device_import_preview(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let raw_json = if let Some(path) = str_field(req, "path") {
        match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                return error_frame(
                    Some(&req.id),
                    ErrorCode::NotFound,
                    format!("cannot read file: {e}"),
                );
            }
        }
    } else if let Some(text) = str_field(req, "json") {
        text.to_owned()
    } else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "path or json required",
        );
    };
    let batch = match parse_tinytuya_export(&raw_json) {
        Ok(b) => b,
        Err(e) => return error_frame(Some(&req.id), ErrorCode::InvalidValue, e.to_string()),
    };
    let preview = batch.preview();
    let entries: Vec<Value> = preview.entries.iter().map(|e| json!({
        "index": e.index, "name": e.name, "masked_vendor_id": e.masked_vendor_id,
        "masked_product_id": e.masked_product_id, "protocol": e.protocol, "host_hint": e.host_hint,
    })).collect();
    let issues: Vec<Value> = preview
        .issues
        .iter()
        .map(|i| {
            json!({
                "index": i.index, "masked_vendor_id": i.masked_vendor_id,
                "kind": format!("{:?}", i.kind), "detail": i.detail,
            })
        })
        .collect();
    core.seq += 1;
    let token = format!("imp_{}_{}", now_ms(), core.seq);
    core.pending_imports.insert(token.clone(), batch);
    ok_frame(
        &req.id,
        json!({ "token": token, "entries": entries, "issues": issues }),
    )
}

pub fn device_import_confirm(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, "") else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "explicit home_id required before import",
        );
    };
    let Some(token) = str_field(req, "token") else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "preview token required",
        );
    };
    let Some(batch) = core.pending_imports.remove(token) else {
        return error_frame(
            Some(&req.id),
            ErrorCode::NotFound,
            "import preview expired or not found",
        );
    };
    let store = core.secret_store.clone();
    match enroll_import(&mut core.conn, store.as_ref(), Some(&home_id), &batch) {
        Ok(report) => {
            let outcomes: Vec<Value> = report.outcomes.into_iter().map(|o| match o {
                ImportOutcome::Enrolled { device_id, masked_vendor_id } => json!({ "status": "enrolled", "device_id": device_id.as_str(), "masked_vendor_id": masked_vendor_id }),
                ImportOutcome::AlreadyEnrolled { device_id, masked_vendor_id } => json!({ "status": "already_enrolled", "device_id": device_id.as_str(), "masked_vendor_id": masked_vendor_id }),
                ImportOutcome::KeyChangeDetected { device_id, masked_vendor_id, prompt } => json!({ "status": "key_change_detected", "device_id": device_id.as_str(), "masked_vendor_id": masked_vendor_id, "prompt": prompt }),
            }).collect();
            ok_frame(
                &req.id,
                json!({ "home_id": report.home_id.as_str(), "outcomes": outcomes, "skipped_issues": report.skipped_issues }),
            )
        }
        Err(e) => {
            core.pending_imports.insert(token.to_owned(), batch);
            error_frame(Some(&req.id), ErrorCode::Forbidden, e.to_string())
        }
    }
}

pub fn device_key_rotate(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let (Some(dev_raw), Some(key_raw)) = (str_field(req, "device_id"), str_field(req, "new_key"))
    else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "device_id and new_key required",
        );
    };
    let authorized = req
        .payload
        .as_ref()
        .and_then(|p| p.get("authorized"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (Ok(dev_id), Some(new_key)) = (
        DeviceId::new(dev_raw.to_owned()),
        LocalKey::new(key_raw.trim().to_owned()),
    ) else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "invalid device id or key",
        );
    };
    let store = core.secret_store.clone();
    match replace_device_key(
        &mut core.conn,
        store.as_ref(),
        &home_id,
        &dev_id,
        &new_key,
        authorized,
    ) {
        Ok(res) => ok_frame(
            &req.id,
            json!({ "device_id": res.device_id.as_str(), "old_key_retired": res.old_key_retired }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::Forbidden, e.to_string()),
    }
}

pub fn device_update_host(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let (Some(dev_raw), Some(host)) = (str_field(req, "device_id"), str_field(req, "host_hint"))
    else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "device_id and host_hint required",
        );
    };
    if let Err(e) = core.conn.execute(
        "UPDATE devices SET host_hint = ?1 WHERE home_id = ?2 AND id = ?3;",
        params![host.trim(), home_id.as_str(), dev_raw],
    ) {
        return error_frame(Some(&req.id), ErrorCode::InternalError, e.to_string());
    }
    ok_frame(&req.id, json!({ "updated": true }))
}

pub fn device_remove_preview(core: &DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(dev_raw) = str_field(req, "device_id") else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "device_id required");
    };
    let Ok(dev_id) = DeviceId::new(dev_raw.to_owned()) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid device id");
    };
    match preview_device_removal(&core.conn, &home_id, &dev_id) {
        Ok(p) => ok_frame(
            &req.id,
            json!({
                "device_id": p.device_id.as_str(), "name": p.name,
                "masked_vendor_id": p.masked_vendor_id, "channel_count": p.channel_count,
                "affected_groups": p.affected_groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
                "affected_grants": p.affected_grants, "affected_schedules": p.affected_schedules,
                "vendor_pairing_preserved": p.vendor_pairing_preserved,
            }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::NotFound, e.to_string()),
    }
}

pub fn device_remove_confirm(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(dev_raw) = str_field(req, "device_id") else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "device_id required");
    };
    let confirmed = req
        .payload
        .as_ref()
        .and_then(|p| p.get("confirmed"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Ok(dev_id) = DeviceId::new(dev_raw.to_owned()) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid device id");
    };
    let store = core.secret_store.clone();
    match remove_device_local(&mut core.conn, store.as_ref(), &home_id, &dev_id, confirmed) {
        Ok(r) => ok_frame(
            &req.id,
            json!({ "removed": true, "credential_deleted": r.credential_deleted, "vendor_pairing_preserved": true }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InvalidValue, e.to_string()),
    }
}

pub fn group_create(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(name_raw) = str_field(req, "name") else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "group name required",
        );
    };
    let Ok(name) = DisplayName::new(name_raw) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid group name");
    };
    let ch_ids: Vec<ChannelId> = req
        .payload
        .as_ref()
        .and_then(|p| p.get("channel_ids"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| ChannelId::new(s.to_owned()).ok())
                .collect()
        })
        .unwrap_or_default();
    if ch_ids.is_empty() {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "at least one channel_id required",
        );
    }
    core.seq += 1;
    let id = format!("grp_{}_{}", now_ms(), core.seq);
    match create_group(&mut core.conn, &home_id, &id, &name, &ch_ids) {
        Ok(saved) => ok_frame(
            &req.id,
            json!({ "id": id, "name": name.as_str(), "count": saved.len() }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InvalidValue, e.to_string()),
    }
}

pub fn group_suggest(core: &DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    match suggest_group_channels(&core.conn, &home_id) {
        Ok(ids) => ok_frame(
            &req.id,
            json!({ "channel_ids": ids.iter().map(ChannelId::as_str).collect::<Vec<_>>() }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InternalError, e.to_string()),
    }
}

pub fn profile_inspect(req: &IpcRequest) -> Value {
    let Some(toml_text) = str_field(req, "toml") else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "toml text required");
    };
    match tuya_profiles::parse_profile(toml_text).map(|p| inspect_profile(&p)) {
        Ok(info) => ok_frame(
            &req.id,
            json!({
                "id": info.profile_id, "version": info.version,
                "channels": info.channels.iter().map(|c| json!({
                    "key": c.key, "name": c.name, "kind": format!("{:?}", c.kind),
                    "lan_dp": c.lan_dp, "cloud_code": c.cloud_code,
                    "lan_verified": c.lan_verified, "cloud_verified": c.cloud_verified,
                })).collect::<Vec<_>>(),
                "properties": info.properties.iter().map(|p| json!({
                    "name": p.name, "data_type": format!("{:?}", p.data_type),
                    "lan_dp": p.lan_dp, "read_only": p.read_only,
                })).collect::<Vec<_>>(),
            }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InvalidValue, e.to_string()),
    }
}

fn query_homes(core: &DaemonCore) -> Vec<Value> {
    let Ok(mut stmt) = core.conn.prepare(
        "SELECT id, name, timezone, owner_id FROM homes WHERE owner_id = ?1 ORDER BY name, id;",
    ) else {
        return Vec::new();
    };
    stmt.query_map([&core.owner_id], |r| Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "timezone": r.get::<_, String>(2)?, "owner_id": r.get::<_, String>(3)? })))
        .ok().map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
}

fn query_rooms(core: &DaemonCore, home_id: &str) -> Vec<Value> {
    let Ok(mut stmt) = core
        .conn
        .prepare("SELECT id, name FROM rooms WHERE home_id = ?1 ORDER BY name, id;")
    else {
        return Vec::new();
    };
    stmt.query_map(params![home_id], |r| {
        Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)? }))
    })
    .ok()
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

pub(crate) fn query_devices(core: &DaemonCore, home_id: &str) -> Vec<Value> {
    let Ok(mut stmt) = core.conn.prepare(
        "SELECT id, vendor_id, name, product_id, protocol, host_hint, key_ref IS NOT NULL, last_seen_ms
         FROM devices WHERE home_id = ?1 ORDER BY name, id;",
    ) else { return Vec::new(); };
    stmt.query_map(params![home_id], |r| {
        let vid: String = r.get(1)?;
        let pid: Option<String> = r.get(3)?;
        Ok(json!({
            "id": r.get::<_, String>(0)?,
            "masked_vendor_id": mask_identifier(&vid),
            "name": r.get::<_, String>(2)?,
            "masked_product_id": pid.as_deref().map(mask_identifier),
            "protocol": r.get::<_, Option<String>>(4)?,
            "host_hint": r.get::<_, Option<String>>(5)?,
            "has_key_ref": r.get::<_, bool>(6)?,
            "last_seen_ms": r.get::<_, Option<i64>>(7)?,
        }))
    })
    .ok()
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

pub(crate) fn query_channels(core: &DaemonCore, home_id: &str, owner_id: &str) -> Vec<Value> {
    let Ok(mut stmt) = core.conn.prepare(
        "SELECT c.id, c.device_id, d.name, c.room_id, r.name, c.name, c.kind, c.lan_dp, c.cloud_code,
                c.lan_verified, c.cloud_verified, o.value_json, o.observed_ms, o.revision,
                EXISTS(SELECT 1 FROM favourites f WHERE f.home_id = c.home_id AND f.user_id = ?2 AND f.channel_id = c.id)
         FROM channels c
         JOIN devices d ON d.home_id = c.home_id AND d.id = c.device_id
         LEFT JOIN rooms r ON r.home_id = c.home_id AND r.id = c.room_id
         LEFT JOIN observations o ON o.home_id = c.home_id AND o.channel_id = c.id
         WHERE c.home_id = ?1 ORDER BY c.device_id, c.lan_dp, c.name;",
    ) else { return Vec::new(); };
    stmt.query_map(params![home_id, owner_id], |r| {
        Ok(json!({
            "id": r.get::<_, String>(0)?,
            "device_id": r.get::<_, String>(1)?,
            "device_name": r.get::<_, String>(2)?,
            "room_id": r.get::<_, Option<String>>(3)?,
            "room_name": r.get::<_, Option<String>>(4)?,
            "name": r.get::<_, String>(5)?,
            "kind": r.get::<_, String>(6)?,
            "lan_dp": r.get::<_, Option<i64>>(7)?,
            "cloud_code": r.get::<_, Option<String>>(8)?,
            "lan_verified": r.get::<_, i64>(9)? == 1,
            "cloud_verified": r.get::<_, i64>(10)? == 1,
            "value_json": r.get::<_, Option<String>>(11)?,
            "observed_ms": r.get::<_, Option<i64>>(12)?,
            "revision": r.get::<_, Option<i64>>(13)?,
            "favourite": r.get::<_, i64>(14)? == 1,
        }))
    })
    .ok()
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

fn query_groups(core: &DaemonCore, home_id: &str) -> Vec<Value> {
    let Ok(mut stmt) = core.conn.prepare(
        "SELECT g.id, g.name, gc.channel_id FROM channel_groups g
         LEFT JOIN group_channels gc ON gc.home_id = g.home_id AND gc.group_id = g.id
         WHERE g.home_id = ?1 ORDER BY g.name, g.id, gc.channel_id;",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([home_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    }) else {
        return Vec::new();
    };
    let mut groups: Vec<Value> = Vec::new();
    for (id, name, channel) in rows.flatten() {
        if groups.last().is_none_or(|g| g["id"] != id) {
            groups.push(json!({"id": id, "name": name, "channel_ids": []}));
        }
        if let Some(channel) = channel
            && let Some(ids) = groups
                .last_mut()
                .and_then(|g| g["channel_ids"].as_array_mut())
        {
            ids.push(Value::String(channel));
        }
    }
    groups
}

fn query_members(core: &DaemonCore, home_id: &str) -> Vec<Value> {
    let Ok(mut stmt) = core.conn.prepare(
        "SELECT m.user_id, u.name, m.role, m.expires_ms FROM members m
         JOIN users u ON u.id = m.user_id WHERE m.home_id = ?1 ORDER BY m.role, u.name;",
    ) else {
        return Vec::new();
    };
    stmt.query_map(params![home_id], |r| {
        Ok(json!({
            "user_id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?,
            "role": r.get::<_, String>(2)?, "expires_ms": r.get::<_, Option<i64>>(3)?,
        }))
    })
    .ok()
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

fn query_automations(core: &DaemonCore, home_id: &str) -> Vec<Value> {
    let Ok(mut stmt) = core.conn.prepare(
        "SELECT id, name, kind, enabled, paused, cooldown_ms FROM automations WHERE home_id = ?1 ORDER BY name;",
    ) else { return Vec::new(); };
    stmt.query_map(params![home_id], |r| Ok(json!({
        "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?,
        "enabled": r.get::<_, i64>(3)? == 1, "paused": r.get::<_, i64>(4)? == 1, "cooldown_ms": r.get::<_, i64>(5)?,
    }))).ok().map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
}

fn query_audit(core: &DaemonCore, home_id: &str) -> Vec<Value> {
    let Ok(mut stmt) = core.conn.prepare(
        "SELECT seq, action, target_id, outcome, created_ms FROM audit_events
         WHERE home_id = ?1 ORDER BY seq DESC LIMIT 50;",
    ) else {
        return Vec::new();
    };
    stmt.query_map(params![home_id], |r| {
        Ok(json!({
            "seq": r.get::<_, i64>(0)?, "action": r.get::<_, String>(1)?,
            "target_id": r.get::<_, Option<String>>(2)?, "outcome": r.get::<_, String>(3)?,
            "created_ms": r.get::<_, i64>(4)?,
        }))
    })
    .ok()
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}
