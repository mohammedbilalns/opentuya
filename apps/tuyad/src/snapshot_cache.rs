//! Keep just the most recent owner snapshot. Reads may finish while an unrelated
//! SQLite write is waiting for the disk, using the last committed state.

use crate::backend::{DaemonCore, RealDaemon};
use crate::ops_core;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

#[derive(Default, Clone)]
pub(crate) struct SnapshotCache(Arc<Mutex<Option<Entry>>>);

struct Entry {
    stored: Instant,
    response: Arc<Value>,
}

impl SnapshotCache {
    fn read(&self, req: &IpcRequest) -> Option<Value> {
        let response = {
            let slot = self.0.lock().ok()?;
            let entry = slot.as_ref()?;
            if entry.stored.elapsed() > Duration::from_secs(1) {
                return None;
            }
            Arc::clone(&entry.response)
        };
        let data = &response["data"];
        let selected = req
            .home
            .as_deref()
            .or_else(|| req.payload.as_ref()?.get("home_id")?.as_str())
            .or_else(|| data["homes"][0]["id"].as_str())?;
        if data["selected_home_id"] != selected {
            return None;
        }
        let mut frame = (*response).clone();
        frame["id"] = json!(req.id);
        Some(frame)
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = None;
        }
    }

    fn load(&self, core: &DaemonCore, request: &IpcRequest) -> Value {
        if let Some(frame) = self.read(request) {
            return frame;
        }
        let frame = ops_core::ui_snapshot(core, request);
        if frame["event"] == "ok"
            && let Ok(mut slot) = self.0.lock()
        {
            *slot = Some(Entry {
                stored: Instant::now(),
                response: Arc::new(frame.clone()),
            });
        }
        frame
    }
}

impl RealDaemon {
    pub(crate) async fn cached_snapshot(&self, req: &IpcRequest) -> Value {
        if let Some(frame) = self.snapshots.read(req) {
            return frame;
        }
        let cache = self.snapshots.clone();
        let request = req.clone();
        self.with_core(move |core| cache.load(core, &request))
            .await
            .unwrap_or_else(|e| error_frame(Some(&req.id), ErrorCode::InternalError, e))
    }
}
