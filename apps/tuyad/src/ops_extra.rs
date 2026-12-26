//! Automation, sharing, optional cloud, backup/restore, diagnostics, and audit IPC handlers.

use crate::backend::{CloudAccountEntry, DaemonCore, now_ms, ok_frame};
use rusqlite::params;
use serde_json::{Value, json};
use std::path::PathBuf;
use tuya_automation::{
    Action, ActionExecutor, ActionOutcome, Automation, AutomationKind, ExecutionRequest, Trigger,
    TriggerKind, list_runs, preview_scene, save_automation, set_paused,
};
use tuya_domain::{ChannelId, HomeId, PropertyValue, UserId};
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};
use tuya_storage::{XdgPaths, backup_database, restore_database};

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

struct NoopExecutor {
    note: String,
}

impl ActionExecutor for NoopExecutor {
    fn execute_action(
        &mut self,
        _request_id: &str,
        _channel_id: &ChannelId,
        _desired: &PropertyValue,
    ) -> (ActionOutcome, String) {
        (ActionOutcome::Unknown, self.note.clone())
    }
}

pub fn automation_save(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Ok(creator_id) = UserId::new(core.owner_id.clone()) else {
        return error_frame(Some(&req.id), ErrorCode::InternalError, "invalid owner id");
    };
    let Some(name) = str_field(req, "name")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "name required");
    };
    let kind = match str_field(req, "kind").unwrap_or("scene") {
        "rule" => AutomationKind::Rule,
        _ => AutomationKind::Scene,
    };
    let trigger_kind = match str_field(req, "trigger_kind").unwrap_or("manual") {
        "schedule" => TriggerKind::Schedule,
        "countdown" => TriggerKind::Countdown,
        "sensor" => TriggerKind::Sensor,
        "sunrise" => TriggerKind::Sunrise,
        "sunset" => TriggerKind::Sunset,
        _ => TriggerKind::Manual,
    };
    let trigger_spec = str_field(req, "trigger_spec").unwrap_or("{}");
    let cooldown_ms = req
        .payload
        .as_ref()
        .and_then(|p| p.get("cooldown_ms"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let max_chain = req
        .payload
        .as_ref()
        .and_then(|p| p.get("max_chain_depth"))
        .and_then(Value::as_u64)
        .unwrap_or(3) as u32;
    let skip_missed = req
        .payload
        .as_ref()
        .and_then(|p| p.get("skip_missed"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let desired = req
        .payload
        .as_ref()
        .and_then(|p| p.get("value"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let actions: Vec<Action> = req
        .payload
        .as_ref()
        .and_then(|p| p.get("channel_ids"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| ChannelId::new(s.to_owned()).ok())
                .map(|channel_id| Action {
                    channel_id,
                    desired: PropertyValue::Bool(desired),
                })
                .collect()
        })
        .unwrap_or_default();
    if actions.is_empty() {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "at least one target channel required",
        );
    }
    core.seq += 1;
    let id = format!("auto_{}_{}", now_ms(), core.seq);
    let auto = Automation {
        home_id,
        id: id.clone(),
        name: name.to_owned(),
        kind,
        creator_id,
        enabled: true,
        paused: false,
        cooldown_ms,
        max_chain_depth: max_chain.max(1),
        skip_missed,
        created_ms: now_ms(),
        triggers: vec![Trigger {
            id: format!("{id}_tr"),
            kind: trigger_kind,
            spec_json: trigger_spec.to_owned(),
        }],
        conditions: Vec::new(),
        actions,
    };
    match save_automation(&core.conn, &auto) {
        Ok(()) => ok_frame(&req.id, json!({ "id": id, "name": name })),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InvalidValue, e.to_string()),
    }
}

pub fn automation_preview(core: &DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(id) = str_field(req, "automation_id") else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "automation_id required",
        );
    };
    match preview_scene(&core.conn, &home_id, id) {
        Ok(p) => ok_frame(
            &req.id,
            json!({
                "id": p.automation_id, "name": p.name,
                "items": p.items.iter().map(|i| json!({
                    "channel_id": i.channel_id.as_str(), "name": i.channel_name,
                    "current": i.current_value_json, "desired": i.desired,
                })).collect::<Vec<_>>(),
            }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::NotFound, e.to_string()),
    }
}

pub fn automation_run(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(id) = str_field(req, "automation_id") else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "automation_id required",
        );
    };
    let dry_run = req
        .payload
        .as_ref()
        .and_then(|p| p.get("dry_run"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut exec = NoopExecutor {
        note: "queued via local UI; verify device state after LAN dispatch".to_owned(),
    };
    let run_req = ExecutionRequest {
        home_id,
        automation_id: id.to_owned(),
        occurrence_key: req.id.clone(),
        now_ms: now_ms(),
        chain_depth: 0,
        dry_run,
    };
    match core
        .automation_engine
        .execute(&core.conn, &run_req, &mut exec)
    {
        Ok(run) => ok_frame(
            &req.id,
            json!({
                "run_id": run.id, "status": format!("{:?}", run.status),
                "dry_run": run.dry_run, "detail": run.detail, "results": run.results,
            }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InvalidValue, e.to_string()),
    }
}

pub fn automation_pause(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(id) = str_field(req, "automation_id") else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "automation_id required",
        );
    };
    let paused = req
        .payload
        .as_ref()
        .and_then(|p| p.get("paused"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    match set_paused(&core.conn, &home_id, id, paused) {
        Ok(()) => ok_frame(&req.id, json!({ "paused": paused })),
        Err(e) => error_frame(Some(&req.id), ErrorCode::NotFound, e.to_string()),
    }
}

pub fn automation_global_stop(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let stopped = req
        .payload
        .as_ref()
        .and_then(|p| p.get("stopped"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    core.automation_engine.set_global_stop(stopped);
    ok_frame(&req.id, json!({ "global_stop": stopped }))
}

pub fn automation_runs(core: &DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(id) = str_field(req, "automation_id") else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "automation_id required",
        );
    };
    match list_runs(&core.conn, &home_id, id) {
        Ok(runs) => ok_frame(
            &req.id,
            json!({
                "runs": runs.into_iter().map(|r| json!({
                    "id": r.id, "status": format!("{:?}", r.status), "dry_run": r.dry_run,
                    "detail": r.detail, "started_ms": r.started_ms, "results": r.results,
                })).collect::<Vec<_>>(),
            }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InternalError, e.to_string()),
    }
}

#[cfg(feature = "sharing")]
pub fn sharing_invite_create(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    use tuya_sharing::{ChannelGrantSelection, GrantAccess, InviteRole, create_invitation};
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Ok(issuer_id) = UserId::new(core.owner_id.clone()) else {
        return error_frame(Some(&req.id), ErrorCode::InternalError, "invalid owner id");
    };
    let role = match str_field(req, "role").unwrap_or("guest") {
        "admin" => InviteRole::Admin,
        "member" => InviteRole::Member,
        _ => InviteRole::Guest,
    };
    let access = if str_field(req, "access") == Some("control") {
        GrantAccess::Control
    } else {
        GrantAccess::View
    };
    let grants: Vec<ChannelGrantSelection> = req
        .payload
        .as_ref()
        .and_then(|p| p.get("channel_ids"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| ChannelId::new(s.to_owned()).ok())
                .map(|channel_id| ChannelGrantSelection { channel_id, access })
                .collect()
        })
        .unwrap_or_default();
    let ttl_hours = req
        .payload
        .as_ref()
        .and_then(|p| p.get("ttl_hours"))
        .and_then(Value::as_u64)
        .unwrap_or(24)
        .clamp(1, 720);
    let now = u64::try_from(now_ms().max(0)).unwrap_or(0);
    let base_url = str_field(req, "base_url").unwrap_or("https://home.local/join");
    let confirmed = req
        .payload
        .as_ref()
        .and_then(|p| p.get("preview_confirmed"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match create_invitation(
        &mut core.conn,
        &home_id,
        &issuer_id,
        role,
        &grants,
        base_url,
        now + ttl_hours * 3_600_000,
        now,
        confirmed,
    ) {
        Ok(issued) => ok_frame(
            &req.id,
            json!({
                "invitation_id": issued.invitation_id, "role": issued.preview.role.as_str(),
                "grants_count": issued.preview.grants.len(), "expires_ms": issued.preview.expires_ms,
                "fragment_url": issued.fragment_url,
            }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::Forbidden, e.to_string()),
    }
}

#[cfg(not(feature = "sharing"))]
pub fn sharing_invite_create(_core: &mut DaemonCore, req: &IpcRequest) -> Value {
    error_frame(
        Some(&req.id),
        ErrorCode::Unsupported,
        "sharing feature not compiled in tuyad",
    )
}

#[cfg(feature = "sharing")]
pub fn sharing_invite_redeem(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Some(raw_token) = str_field(req, "invite_url_or_token")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "invite URL or token required",
        );
    };
    let token = raw_token
        .split_once("#invite=")
        .map_or(raw_token, |(_, tok)| tok);
    let user_name = str_field(req, "display_name")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Invited Member");
    core.seq += 1;
    let uid_str = format!("usr_inv_{}_{}", now_ms(), core.seq);
    let _ = core.conn.execute(
        "INSERT INTO users (id, name, issuer, subject) VALUES (?1, ?2, 'local://invite', ?1);",
        params![uid_str, user_name],
    );
    let Ok(uid) = UserId::new(uid_str) else {
        return error_frame(Some(&req.id), ErrorCode::InternalError, "invalid user id");
    };
    let now = u64::try_from(now_ms().max(0)).unwrap_or(0);
    match tuya_sharing::redeem_invitation(&mut core.conn, Some(&uid), token, now) {
        Ok(res) => ok_frame(
            &req.id,
            json!({
                "home_id": res.home_id.as_str(), "user_id": res.user_id.as_str(),
                "role": res.role.as_str(), "grants_copied": res.grants_copied,
            }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::Forbidden, e.to_string()),
    }
}

#[cfg(not(feature = "sharing"))]
pub fn sharing_invite_redeem(_core: &mut DaemonCore, req: &IpcRequest) -> Value {
    error_frame(
        Some(&req.id),
        ErrorCode::Unsupported,
        "sharing feature not compiled in tuyad",
    )
}

#[cfg(feature = "sharing")]
pub fn sharing_member_revoke(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(target_raw) = str_field(req, "user_id") else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "user_id required");
    };
    let (Ok(actor), Ok(target)) = (
        UserId::new(core.owner_id.clone()),
        UserId::new(target_raw.to_owned()),
    ) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid user id");
    };
    let now = u64::try_from(now_ms().max(0)).unwrap_or(0);
    match tuya_sharing::revoke_member(&mut core.conn, &home_id, &actor, &target, now) {
        Ok(eff) => ok_frame(
            &req.id,
            json!({
                "revoked_user_id": eff.revoked_user_id.as_str(),
                "invalidated_invitations": eff.invalidated_invitations,
                "cancelled_commands": eff.cancelled_commands,
            }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::Forbidden, e.to_string()),
    }
}

#[cfg(not(feature = "sharing"))]
pub fn sharing_member_revoke(_core: &mut DaemonCore, req: &IpcRequest) -> Value {
    error_frame(
        Some(&req.id),
        ErrorCode::Unsupported,
        "sharing feature not compiled in tuyad",
    )
}

#[cfg(feature = "sharing")]
pub fn sharing_transfer_ownership(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Some(new_owner_raw) = str_field(req, "new_owner_id") else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "new_owner_id required",
        );
    };
    let (Ok(cur), Ok(next)) = (
        UserId::new(core.owner_id.clone()),
        UserId::new(new_owner_raw.to_owned()),
    ) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid user id");
    };
    let now = u64::try_from(now_ms().max(0)).unwrap_or(0);
    match tuya_sharing::transfer_ownership(
        &mut core.conn,
        &home_id,
        &cur,
        &next,
        Some(tuya_sharing::InviteRole::Admin),
        now,
    ) {
        Ok(()) => ok_frame(&req.id, json!({ "transferred_to": next.as_str() })),
        Err(e) => error_frame(Some(&req.id), ErrorCode::Forbidden, e.to_string()),
    }
}

#[cfg(not(feature = "sharing"))]
pub fn sharing_transfer_ownership(_core: &mut DaemonCore, req: &IpcRequest) -> Value {
    error_frame(
        Some(&req.id),
        ErrorCode::Unsupported,
        "sharing feature not compiled in tuyad",
    )
}

pub fn cloud_account_add(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    if !cfg!(feature = "cloud") {
        return error_frame(
            Some(&req.id),
            ErrorCode::Unsupported,
            "cloud feature not compiled in tuyad",
        );
    }
    let (Some(provider), Some(region)) = (str_field(req, "provider"), str_field(req, "region"))
    else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "provider and region required",
        );
    };
    let label = str_field(req, "label").unwrap_or(region).trim().to_owned();
    core.seq += 1;
    let id = format!("acct_{}_{}", now_ms(), core.seq);
    core.cloud_accounts.push(CloudAccountEntry {
        id: id.clone(),
        provider: provider.trim().to_owned(),
        region: region.trim().to_owned(),
        label,
    });
    ok_frame(
        &req.id,
        json!({ "id": id, "status": "unavailable", "note": "all cloud capabilities stay disabled until developer client and QR authorization are configured" }),
    )
}

pub fn cloud_disconnect(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    let Some(acct_id) = str_field(req, "account_id") else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "account_id required",
        );
    };
    core.cloud_accounts.retain(|a| a.id != acct_id);
    ok_frame(
        &req.id,
        json!({ "disconnected": acct_id, "local_homes_preserved": true }),
    )
}

pub fn backup_create(core: &DaemonCore, req: &IpcRequest) -> Value {
    let dest = match str_field(req, "dest_path") {
        Some(p) if !p.trim().is_empty() => PathBuf::from(p.trim()),
        _ => match XdgPaths::from_env() {
            Ok(p) => p
                .data_dir
                .join("backups")
                .join(format!("tuyad-{}.db", now_ms())),
            Err(e) => return error_frame(Some(&req.id), ErrorCode::InternalError, e.to_string()),
        },
    };
    match backup_database(&core.conn, &dest) {
        Ok(()) => ok_frame(
            &req.id,
            json!({ "backup_path": dest.display().to_string() }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InternalError, e.to_string()),
    }
}

pub fn backup_restore(req: &IpcRequest) -> Value {
    let (Some(src), Some(dst)) = (str_field(req, "backup_path"), str_field(req, "target_path"))
    else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InvalidValue,
            "backup_path and target_path required",
        );
    };
    match restore_database(
        &PathBuf::from(src.trim()),
        &PathBuf::from(dst.trim()),
        now_ms(),
    ) {
        Ok(s) => ok_frame(
            &req.id,
            json!({
                "schema_version": s.schema_version, "sessions_revoked": s.sessions_revoked,
                "invitations_revoked": s.invitations_revoked,
                "commands_marked_unknown": s.commands_marked_unknown,
                "observations_marked_stale": s.observations_marked_stale,
            }),
        ),
        Err(e) => error_frame(Some(&req.id), ErrorCode::InvalidValue, e.to_string()),
    }
}

pub fn diagnostics_export(core: &DaemonCore, req: &IpcRequest) -> Value {
    let dev_count: i64 = core
        .conn
        .query_row("SELECT COUNT(*) FROM devices;", [], |r| r.get(0))
        .unwrap_or(0);
    let ch_count: i64 = core
        .conn
        .query_row("SELECT COUNT(*) FROM channels;", [], |r| r.get(0))
        .unwrap_or(0);
    let ver_count: i64 = core
        .conn
        .query_row(
            "SELECT COUNT(*) FROM channels WHERE lan_verified = 1;",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    ok_frame(
        &req.id,
        json!({
            "redacted": true, "devices": dev_count, "channels": ch_count, "lan_verified": ver_count,
            "schema_version": tuya_storage::SCHEMA_VERSION,
            "note": "contains no local keys, tokens, private IP addresses, or raw vendor IDs",
        }),
    )
}

pub fn audit_list(core: &DaemonCore, req: &IpcRequest) -> Value {
    let Ok(home_id) = parse_home(req, &core.default_home_id) else {
        return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
    };
    let Ok(mut stmt) = core.conn.prepare(
        "SELECT seq, action, target_id, outcome, created_ms FROM audit_events
         WHERE home_id = ?1 ORDER BY seq DESC LIMIT 100;",
    ) else {
        return error_frame(
            Some(&req.id),
            ErrorCode::InternalError,
            "audit query failed",
        );
    };
    let rows: Vec<Value> = stmt
        .query_map(params![home_id.as_str()], |r| {
            Ok(json!({
                "seq": r.get::<_, i64>(0)?, "action": r.get::<_, String>(1)?,
                "target_id": r.get::<_, Option<String>>(2)?, "outcome": r.get::<_, String>(3)?,
                "created_ms": r.get::<_, i64>(4)?,
            }))
        })
        .ok()
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default();
    ok_frame(&req.id, json!({ "events": rows }))
}
