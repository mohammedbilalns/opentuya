//! Subscription transport for the desktop's cached UI snapshots.

use super::{DesktopIpcClient, IO_TIMEOUT};
use serde_json::Value;
use std::io;
use tokio::io::BufReader;
use tokio::net::unix::OwnedReadHalf;
use tokio::time::timeout;
use tuya_ipc::{IpcRequest, open_subscription_stream, read_value};

pub struct SnapshotStream {
    reader: BufReader<OwnedReadHalf>,
}

impl DesktopIpcClient {
    pub async fn subscribe(&self, home: &str) -> io::Result<(Value, SnapshotStream)> {
        let mut request = self.request("subscribe");
        request["home"] = Value::String(home.to_owned());
        let request: IpcRequest = serde_json::from_value(request)?;
        let (initial, reader) = timeout(
            IO_TIMEOUT,
            open_subscription_stream(self.socket_path(), &request),
        )
        .await??;
        Ok((snapshot_data(initial)?, SnapshotStream { reader }))
    }
}

impl SnapshotStream {
    pub async fn next_snapshot(&mut self) -> io::Result<Value> {
        snapshot_data(read_value(&mut self.reader).await?)
    }
}

fn snapshot_data(mut frame: Value) -> io::Result<Value> {
    match frame["event"].as_str() {
        Some("snapshot" | "resync") => frame
            .as_object_mut()
            .and_then(|fields| fields.remove("data"))
            .filter(Value::is_object)
            .ok_or_else(|| io::Error::other("subscription missing UI snapshot")),
        Some("error") => Err(io::Error::other(
            frame["message"]
                .as_str()
                .unwrap_or("daemon refused subscription")
                .to_owned(),
        )),
        _ => Err(io::Error::other("unexpected subscription event")),
    }
}
