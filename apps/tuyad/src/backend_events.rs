//! Home-scoped latest-value streams. Only the worker registers readers and publishes,
//! so a commit cannot fall between the initial snapshot and subscription.

use crate::backend::{DaemonCore, RealDaemon};
use crate::ops_core;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::watch;
use tuya_ipc::{ErrorCode, IpcRequest, PROTOCOL_VERSION, Updates, error_frame};

pub(crate) struct HomeEvents {
    instance: String,
    cursors: HashMap<String, u64>,
    live: HashMap<String, watch::Sender<Arc<Value>>>,
}

impl Default for HomeEvents {
    fn default() -> Self {
        Self {
            instance: crate::generate_instance_id(),
            cursors: HashMap::new(),
            live: HashMap::new(),
        }
    }
}

impl HomeEvents {
    pub(crate) fn revision(&self, home: &str) -> (&str, u64) {
        (
            &self.instance,
            self.cursors.get(home).copied().unwrap_or_default(),
        )
    }
}

impl RealDaemon {
    pub(crate) async fn open_stream(&self, req: &IpcRequest) -> Result<(Value, Updates), Value> {
        let request = req.clone();
        self.with_core(move |core| core.open_stream(&request))
            .await
            .map_err(|e| error_frame(Some(&req.id), ErrorCode::InternalError, e))?
    }
}

impl DaemonCore {
    fn open_stream(&mut self, req: &IpcRequest) -> Result<(Value, Updates), Value> {
        let home = req
            .home
            .clone()
            .unwrap_or_else(|| ops_core::selected_home_id(self, req));
        if !self.owns_home(&home) {
            return Err(error_frame(
                Some(&req.id),
                ErrorCode::Forbidden,
                "home not available",
            ));
        }
        let cursor = self.events.cursors.get(&home).copied().unwrap_or_default();
        let reason = if req
            .instance_id
            .as_ref()
            .is_some_and(|id| id != &self.events.instance)
        {
            Some("daemon_restarted")
        } else if req.since_cursor.is_some_and(|since| since != cursor) {
            Some("cursor_expired")
        } else {
            None
        };
        let mut frame = self.snapshot_event(&home, cursor);
        frame["id"] = json!(req.id);
        if let Some(reason) = reason {
            frame["event"] = json!("resync");
            frame["reason"] = json!(reason);
        }
        self.events
            .live
            .retain(|_, sender| sender.receiver_count() != 0);
        let rx = self
            .events
            .live
            .entry(home)
            .or_insert_with(|| watch::Sender::new(Arc::new(Value::Null)))
            .subscribe();
        Ok((frame, Updates::Snapshots(rx)))
    }

    pub(crate) fn owns_home(&self, home: &str) -> bool {
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM homes WHERE id=?1 AND owner_id=?2)",
                [home, &self.owner_id],
                |row| row.get(0),
            )
            .unwrap_or(false)
    }

    /// Call once after a successful device transaction. Never await client I/O here.
    pub(crate) fn publish_home(&mut self, home: &str) {
        let cursor = self.events.cursors.entry(home.to_owned()).or_default();
        *cursor = cursor.saturating_add(1);
        let cursor = *cursor;
        let Some(sender) = self.events.live.get(home) else {
            return;
        };
        if sender.receiver_count() == 0 || !self.owns_home(home) {
            self.events.live.remove(home);
            return;
        }
        let frame = self.snapshot_event(home, cursor);
        sender.send_replace(Arc::new(frame));
    }

    fn snapshot_event(&self, home: &str, cursor: u64) -> Value {
        let data = ops_core::snapshot_data(self, home);
        // Keep the watch/Waybar projection small. The full desktop state is in data.
        let channels: Vec<_> = data["channels"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|ch| {
                let value = ch["value_json"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
                json!({"id": ch["id"], "name": ch["name"], "observed": {
                    "value": value, "revision": ch["revision"], "observed_ms": ch["observed_ms"]
                }})
            })
            .collect();
        let mut frame = json!({"v":PROTOCOL_VERSION,"event":"snapshot","home":home,
            "instance_id":self.events.instance,"cursor":cursor,"channels":channels});
        frame["data"] = data;
        frame
    }
}
