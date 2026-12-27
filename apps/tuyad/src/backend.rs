//! Real SQLite-backed daemon state coordinating storage, keyring, LAN, automation, and sharing.

use crate::backend_events::HomeEvents;
use crate::backend_routes::handle_database_request;
use crate::lan;
use crate::maintenance::ImportPreviews;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;
use tuya_automation::AutomationEngine;
use tuya_device_manager::{DeviceScheduler, EngineConfig};
use tuya_ipc::{AsyncIpcHandler, ErrorCode, IpcRequest, PROTOCOL_VERSION, error_frame};
use tuya_storage::{
    DEFAULT_QUEUE_CAPACITY, DbWorker, OsSecretStore, SecretStore, XdgPaths,
    mark_interrupted_pending_unknown,
};

/// Application state owned exclusively by the SQLite worker.
pub struct DaemonCore {
    pub conn: Connection,
    pub secret_store: Arc<dyn SecretStore>,
    pub owner_id: String,
    pub default_home_id: String,
    pub db_path: String,
    pub pending_imports: ImportPreviews,
    pub events: HomeEvents,
    pub automation_engine: AutomationEngine,
    pub cloud_accounts: Vec<CloudAccountEntry>,
    pub seq: u64,
    // Keep the advisory lock through worker shutdown and connection close.
    _instance_lock: std::fs::File,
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
#[derive(Clone)]
pub struct RealDaemon {
    pub(crate) worker: Arc<DbWorker<DaemonCore>>,
    pub(crate) metrics: Arc<crate::metrics::Metrics>,
    pub(crate) snapshots: crate::snapshot_cache::SnapshotCache,
    pub(crate) scheduler: Arc<DeviceScheduler>,
    pub(crate) keyring_permits: Arc<Semaphore>,
    pub(crate) discovery: crate::backend_discovery_scan::DiscoveryScans,
    pub(crate) refresh_permits: Arc<Semaphore>,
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
        // Recovery treats all pending requests as interrupted. Exclude other
        // daemons before migration or recovery, even with different socket paths.
        let lock_path = db_path.with_added_extension("lock");
        tuya_storage::prepare_private_db_file(&lock_path)
            .map_err(|e| format!("database lock setup failed: {e}"))?;
        let instance_lock = std::fs::File::options()
            .write(true)
            .open(lock_path)
            .map_err(|e| format!("cannot open database lock: {e}"))?;
        instance_lock.try_lock().map_err(|err| match err {
            std::fs::TryLockError::WouldBlock => "another daemon owns this database".to_owned(),
            std::fs::TryLockError::Error(error) => format!("cannot lock database: {error}"),
        })?;
        let store = secret_store.clone();
        let path = db_path.display().to_string();
        let worker = DbWorker::open_with(
            db_path,
            &detect_system_timezone(),
            DEFAULT_QUEUE_CAPACITY,
            move |mut conn, boot| {
                mark_interrupted_pending_unknown(&mut conn, now_ms().unsigned_abs())?;
                Ok(DaemonCore {
                    conn,
                    secret_store: store,
                    owner_id: boot.owner_id.to_string(),
                    default_home_id: boot.home_id.to_string(),
                    db_path: path,
                    pending_imports: ImportPreviews::default(),
                    events: HomeEvents::default(),
                    automation_engine: AutomationEngine::new(32),
                    cloud_accounts: Vec::new(),
                    seq: 0,
                    _instance_lock: instance_lock,
                })
            },
        )
        .map_err(|e| format!("database initialization failed: {e}"))?;
        Ok(Self {
            worker: Arc::new(worker),
            metrics: Arc::default(),
            snapshots: Default::default(),
            scheduler: Arc::new(DeviceScheduler::new(
                EngineConfig::default().per_device_queue_limit,
            )),
            keyring_permits: Arc::new(Semaphore::new(4)),
            discovery: crate::backend_discovery_scan::DiscoveryScans::default(),
            refresh_permits: Arc::new(Semaphore::new(
                crate::backend_status::MAX_CONCURRENT_REFRESHES,
            )),
            secret_store,
            lan_pool: lan::LanPool::new(),
        })
    }

    async fn handle_inner(&self, req: &IpcRequest) -> Value {
        match req.op.as_str() {
            "discover" | "device.discover" => self.op_discover(req).await,
            "cloud.fetch_preview" => self.op_cloud_fetch_preview(req).await,
            "device.import_confirm" => self.op_import_confirm(req).await,
            "device.probe" => self.op_probe(req).await,
            "status" => self.op_status(req).await,
            "ui.snapshot" => self.cached_snapshot(req).await,
            "channel.set" => self.op_channel_set(req).await,
            "group.set" => self.op_group_set(req).await,
            "automation.run" => self.op_automation_run(req).await,
            _ => {
                let mut evict = None;
                if matches!(
                    req.op.as_str(),
                    "device.key_rotate" | "device.update_host" | "device.remove_confirm"
                ) && let Some(device) =
                    req.payload.as_ref().and_then(|p| p["device_id"].as_str())
                {
                    let home = req
                        .home
                        .as_deref()
                        .or_else(|| req.payload.as_ref()?.get("home_id")?.as_str())
                        .unwrap_or(self.worker.initial_bootstrap().home_id.as_str());
                    match self.device_lane(home, device).await {
                        Ok(permit) => evict = Some((format!("{home}:{device}"), permit)),
                        Err(err) => return error_with_id(&req.id, err),
                    }
                }
                let owned = req.clone();
                let snapshots = self.snapshots.clone();
                let response = self
                    .with_core(move |core| {
                        // Ownership changes must revoke cached reads before the transfer.
                        if owned.op == "sharing.transfer_ownership" {
                            snapshots.clear();
                        }
                        handle_database_request(core, &owned)
                    })
                    .await
                    .unwrap_or_else(|err| {
                        error_frame(Some(&req.id), ErrorCode::InternalError, err)
                    });
                if let Some((key, _permit)) = evict
                    && response["event"] == "ok"
                {
                    self.lan_pool.evict(&key).await;
                }
                response
            }
        }
    }
}

impl AsyncIpcHandler for RealDaemon {
    fn handle<'a>(
        &'a self,
        req: &'a IpcRequest,
    ) -> Pin<Box<dyn Future<Output = Value> + Send + 'a>> {
        Box::pin(async move {
            let start = std::time::Instant::now();
            let mut frame = self.handle_inner(req).await;
            match req.op.as_str() {
                "channel.set" | "group.set" => self.metrics.commands.record(start.elapsed()),
                "status" => self.metrics.refreshes.record(start.elapsed()),
                "diagnostics.export" if frame["event"] == "ok" => {
                    frame["data"]["performance"] = self.metrics.summary(self.worker.queue_depth());
                }
                _ => {}
            }
            frame
        })
    }

    async fn subscribe(&self, req: &IpcRequest) -> Result<(Value, tuya_ipc::Updates), Value> {
        self.open_stream(req).await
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
