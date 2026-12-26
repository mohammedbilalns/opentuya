//! Real SQLite-backed daemon state coordinating storage, keyring, LAN, automation, and sharing.

use crate::lan;
use crate::{ops_core, ops_extra};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tuya_automation::AutomationEngine;
use tuya_ipc::{AsyncIpcHandler, ErrorCode, IpcRequest, PROTOCOL_VERSION, error_frame};
use tuya_storage::{
    ImportBatch, MIGRATIONS, OsSecretStore, SecretStore, XdgPaths, apply_migrations,
    check_sqlite_capabilities, configure_connection, ensure_local_owner_and_home,
    prepare_private_db_file,
};

/// Mutable core state guarded by a synchronous mutex (never held across `.await`).
pub struct DaemonCore {
    pub conn: Connection,
    pub secret_store: Arc<dyn SecretStore>,
    pub owner_id: String,
    pub default_home_id: String,
    pub db_path: String,
    pub pending_imports: HashMap<String, ImportBatch>,
    pub automation_engine: AutomationEngine,
    pub cloud_accounts: Vec<CloudAccountEntry>,
    pub seq: u64,
}

/// Non-secret metadata for a configured optional cloud account (kept isolated/disabled by default).
#[derive(Debug, Clone)]
pub struct CloudAccountEntry {
    pub id: String,
    pub provider: String,
    pub region: String,
    pub label: String,
}

/// Shared async daemon handle implementing [`AsyncIpcHandler`].
pub struct RealDaemon {
    pub core: Mutex<DaemonCore>,
    pub secret_store: Arc<dyn SecretStore>,
    pub lan_pool: lan::LanPool,
}

impl RealDaemon {
    /// Open or initialize the private XDG SQLite database and OS keyring store.
    pub fn open_xdg() -> Result<Self, String> {
        let paths = XdgPaths::from_env().map_err(|e| format!("XDG path resolution failed: {e}"))?;
        paths
            .ensure_private_dirs()
            .map_err(|e| format!("failed to create private directories: {e}"))?;
        Self::open_at(&paths.db_path, Arc::new(OsSecretStore))
    }

    /// Open or initialize the controller database at `db_path` with the given secret store.
    pub fn open_at(db_path: &Path, secret_store: Arc<dyn SecretStore>) -> Result<Self, String> {
        prepare_private_db_file(db_path)
            .map_err(|e| format!("failed to prepare database {}: {e}", db_path.display()))?;
        let mut conn = Connection::open(db_path)
            .map_err(|e| format!("failed to open database {}: {e}", db_path.display()))?;
        configure_connection(&conn, true).map_err(|e| format!("SQLite config failed: {e}"))?;
        check_sqlite_capabilities(&conn).map_err(|e| format!("SQLite unsupported: {e}"))?;
        apply_migrations(&conn, &MIGRATIONS).map_err(|e| format!("migration failed: {e}"))?;

        let tz = detect_system_timezone();
        let boot = ensure_local_owner_and_home(&mut conn, &tz)
            .map_err(|e| format!("local bootstrap failed: {e}"))?;

        let core = DaemonCore {
            conn,
            secret_store: Arc::clone(&secret_store),
            owner_id: boot.owner_id.as_str().to_owned(),
            default_home_id: boot.home_id.as_str().to_owned(),
            db_path: db_path.display().to_string(),
            pending_imports: HashMap::new(),
            automation_engine: AutomationEngine::new(32),
            cloud_accounts: Vec::new(),
            seq: 0,
        };
        Ok(Self {
            core: Mutex::new(core),
            secret_store,
            lan_pool: lan::LanPool::new(),
        })
    }

    async fn handle_inner(&self, req: &IpcRequest) -> Value {
        match req.op.as_str() {
            "discover" | "device.discover" => self.op_discover(req).await,
            "device.probe" => self.op_probe(req).await,
            "status" => self.op_status(req).await,
            "channel.set" => self.op_channel_set(req).await,
            "group.set" => self.op_group_set(req).await,
            "device.key_rotate" | "device.update_host" | "device.remove_confirm" => {
                let res = {
                    let Ok(mut core) = self.core.lock() else {
                        return error_frame(
                            Some(&req.id),
                            ErrorCode::InternalError,
                            "daemon state lock poisoned",
                        );
                    };
                    match req.op.as_str() {
                        "device.key_rotate" => ops_core::device_key_rotate(&mut core, req),
                        "device.update_host" => ops_core::device_update_host(&mut core, req),
                        _ => ops_core::device_remove_confirm(&mut core, req),
                    }
                };
                if let Some(dev_id) = req
                    .payload
                    .as_ref()
                    .and_then(|p| p.get("device_id"))
                    .and_then(Value::as_str)
                {
                    let key = format!("{}:{dev_id}", req.home.as_deref().unwrap_or(""));
                    self.lan_pool.evict(&key).await;
                }
                res
            }
            _ => {
                let Ok(mut core) = self.core.lock() else {
                    return error_frame(
                        Some(&req.id),
                        ErrorCode::InternalError,
                        "daemon state lock poisoned",
                    );
                };
                match req.op.as_str() {
                    "ui.snapshot" => ops_core::ui_snapshot(&core, req),
                    "home.create" => ops_core::home_create(&mut core, req),
                    "home.rename" => ops_core::home_rename(&mut core, req),
                    "prefs.save" => ops_core::prefs_save(&mut core, req),
                    "favourite.set" => ops_core::favourite_set(&mut core, req, true),
                    "favourite.remove" => ops_core::favourite_set(&mut core, req, false),
                    "room.create" => ops_core::room_create(&mut core, req),
                    "room.rename" => ops_core::room_rename(&mut core, req),
                    "room.remove" => ops_core::room_remove(&mut core, req),
                    "channel.assign" => ops_core::channel_assign(&mut core, req),
                    "channel.verify" => ops_core::channel_verify(&mut core, req),
                    "device.import_preview" => ops_core::device_import_preview(&mut core, req),
                    "device.import_confirm" => ops_core::device_import_confirm(&mut core, req),
                    "device.key_rotate" => ops_core::device_key_rotate(&mut core, req),
                    "device.remove_preview" => ops_core::device_remove_preview(&core, req),
                    "device.remove_confirm" => ops_core::device_remove_confirm(&mut core, req),
                    "device.update_host" => ops_core::device_update_host(&mut core, req),
                    "group.create" => ops_core::group_create(&mut core, req),
                    "group.suggest" => ops_core::group_suggest(&core, req),
                    "profile.inspect" => ops_core::profile_inspect(req),
                    "automation.save" => ops_extra::automation_save(&mut core, req),
                    "automation.preview" => ops_extra::automation_preview(&core, req),
                    "automation.run" => ops_extra::automation_run(&mut core, req),
                    "automation.pause" => ops_extra::automation_pause(&mut core, req),
                    "automation.global_stop" => ops_extra::automation_global_stop(&mut core, req),
                    "automation.runs" => ops_extra::automation_runs(&core, req),
                    "sharing.invite_create" => ops_extra::sharing_invite_create(&mut core, req),
                    "sharing.invite_redeem" => ops_extra::sharing_invite_redeem(&mut core, req),
                    "sharing.member_revoke" => ops_extra::sharing_member_revoke(&mut core, req),
                    "sharing.transfer_ownership" => {
                        ops_extra::sharing_transfer_ownership(&mut core, req)
                    }
                    "cloud.account_add" => ops_extra::cloud_account_add(&mut core, req),
                    "cloud.disconnect" => ops_extra::cloud_disconnect(&mut core, req),
                    "backup.create" => ops_extra::backup_create(&core, req),
                    "backup.restore" => ops_extra::backup_restore(req),
                    "diagnostics.export" => ops_extra::diagnostics_export(&core, req),
                    "audit.list" => ops_extra::audit_list(&core, req),
                    other => error_frame(
                        Some(&req.id),
                        ErrorCode::Unsupported,
                        format!("unknown op {other:?}"),
                    ),
                }
            }
        }
    }
}

impl AsyncIpcHandler for RealDaemon {
    fn handle<'a>(
        &'a self,
        req: &'a IpcRequest,
    ) -> Pin<Box<dyn Future<Output = Value> + Send + 'a>> {
        Box::pin(self.handle_inner(req))
    }
}

pub fn ok_frame(id: &str, data: Value) -> Value {
    json!({
        "v": PROTOCOL_VERSION,
        "event": "ok",
        "id": id,
        "data": data,
    })
}

pub fn now_ms() -> i64 {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    i64::try_from(ms).unwrap_or(i64::MAX)
}

pub fn compiled_features() -> Vec<&'static str> {
    let mut out = Vec::new();
    if cfg!(feature = "desktop") {
        out.push("desktop");
    }
    if cfg!(feature = "sharing") {
        out.push("sharing");
    }
    if cfg!(feature = "cloud") {
        out.push("cloud");
    }
    out
}

pub(crate) fn error_with_id(id: &str, (code, msg): (ErrorCode, String)) -> Value {
    error_frame(Some(id), code, msg)
}

fn detect_system_timezone() -> String {
    if let Ok(tz) = std::env::var("TZ")
        && !tz.trim().is_empty()
    {
        return tz.trim().to_owned();
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime")
        && let Some(idx) = target.to_str().and_then(|s| s.find("zoneinfo/"))
        && let Some(zone) = target.to_str().map(|s| &s[idx + 9..])
        && !zone.is_empty()
    {
        return zone.to_owned();
    }
    "UTC".to_owned()
}
