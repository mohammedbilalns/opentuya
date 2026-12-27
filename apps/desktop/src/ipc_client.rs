//! Synchronous Unix socket IPC client for the GTK4 desktop UI (no Tokio runtime needed).

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tuya_ipc::{MAX_RESPONSE_BYTES, PROTOCOL_VERSION, default_socket_path};

const IO_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug)]
struct RequestIds {
    namespace: u128,
    sequence: AtomicU64,
}

/// Lightweight handle to `tuyad`'s private Unix socket.
#[derive(Debug, Clone)]
pub struct DesktopIpcClient {
    socket_path: Arc<PathBuf>,
    ids: Arc<RequestIds>,
}

impl DesktopIpcClient {
    pub fn new(socket_path: Option<PathBuf>) -> Result<Self, String> {
        let resolved = match socket_path {
            Some(path) => path,
            None => {
                default_socket_path().map_err(|e| format!("cannot resolve socket path: {e}"))?
            }
        };
        let mut namespace = [0; 16];
        getrandom::fill(&mut namespace)
            .map_err(|err| format!("cannot initialize desktop request IDs: {err}"))?;
        Ok(Self {
            socket_path: Arc::new(resolved),
            ids: Arc::new(RequestIds {
                namespace: u128::from_ne_bytes(namespace),
                sequence: AtomicU64::new(1),
            }),
        })
    }

    pub fn socket_path(&self) -> &std::path::Path {
        &self.socket_path
    }

    /// Send one request frame to `tuyad` and return the parsed JSON response or error message.
    #[allow(clippy::too_many_arguments)]
    pub fn call(
        &self,
        op: &str,
        home: Option<&str>,
        channel: Option<&str>,
        group: Option<&str>,
        value: Option<bool>,
        expected_revision: Option<u64>,
        payload: Option<Value>,
    ) -> Result<Value, String> {
        let mut req = self.request(op);
        if let Some(obj) = req.as_object_mut() {
            if let Some(h) = home {
                obj.insert("home".to_owned(), Value::String(h.to_owned()));
            }
            if let Some(c) = channel {
                obj.insert("channel".to_owned(), Value::String(c.to_owned()));
            }
            if let Some(g) = group {
                obj.insert("group".to_owned(), Value::String(g.to_owned()));
            }
            if let Some(v) = value {
                obj.insert("value".to_owned(), Value::Bool(v));
            }
            if let Some(rev) = expected_revision {
                obj.insert("expected_revision".to_owned(), Value::from(rev));
            }
            if let Some(p) = payload {
                obj.insert("payload".to_owned(), p);
            }
        }

        let mut stream = UnixStream::connect(self.socket_path()).map_err(|e| {
            format!(
                "Cannot connect to tuyad at {}: {e}",
                self.socket_path.display()
            )
        })?;
        stream
            .set_read_timeout(Some(IO_TIMEOUT))
            .map_err(|err| format!("could not set IPC read timeout: {err}"))?;
        stream
            .set_write_timeout(Some(IO_TIMEOUT))
            .map_err(|err| format!("could not set IPC write timeout: {err}"))?;

        let mut encoded = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        encoded.push(b'\n');
        stream
            .write_all(&encoded)
            .map_err(|e| format!("IPC write failed: {e}"))?;
        stream
            .flush()
            .map_err(|e| format!("IPC flush failed: {e}"))?;

        let mut reader = BufReader::new(stream.take(MAX_RESPONSE_BYTES as u64 + 1));
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| format_read_error(&e, IO_TIMEOUT))?;
        if line.is_empty() {
            return Err("tuyad closed the connection without responding".to_owned());
        }
        if line.len() > MAX_RESPONSE_BYTES + 1 || !line.ends_with('\n') {
            return Err("invalid or oversized IPC response frame".to_owned());
        }
        let resp: Value =
            serde_json::from_str(&line).map_err(|e| format!("invalid daemon JSON: {e}"))?;
        if resp.get("event").and_then(Value::as_str) == Some("error") {
            let msg = resp
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("daemon returned an error");
            return Err(msg.to_owned());
        }
        Ok(resp)
    }

    pub fn snapshot(&self, home: Option<&str>) -> Result<Value, String> {
        let mut resp = self.call("ui.snapshot", home, None, None, None, None, None)?;
        resp.as_object_mut()
            .and_then(|fields| fields.remove("data"))
            .ok_or_else(|| "daemon snapshot missing data payload".to_owned())
    }

    fn request(&self, op: &str) -> Value {
        let seq = self.ids.sequence.fetch_add(1, Ordering::Relaxed);
        json!({
            "v": PROTOCOL_VERSION,
            "id": format!("desk_{:032x}_{seq}", self.ids.namespace),
            "op": op,
        })
    }
}

#[cfg(feature = "gtk")]
mod subscription;
#[cfg(feature = "gtk")]
pub use subscription::SnapshotStream;

fn format_read_error(err: &std::io::Error, timeout: Duration) -> String {
    if matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        format!(
            "IPC timed out waiting for tuyad after {}s",
            timeout.as_secs()
        )
    } else {
        format!("IPC read failed: {err}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    #[test]
    fn formats_would_block_and_timed_out_as_friendly_timeout() {
        let timeout = Duration::from_secs(15);
        for kind in [ErrorKind::WouldBlock, ErrorKind::TimedOut] {
            assert_eq!(
                format_read_error(&Error::from(kind), timeout),
                "IPC timed out waiting for tuyad after 15s"
            );
        }
        assert!(
            format_read_error(&Error::from(ErrorKind::BrokenPipe), timeout)
                .starts_with("IPC read failed: ")
        );
    }

    #[test]
    fn request_ids_are_unique_across_clients_and_shared_by_clones() {
        let new_client = || {
            DesktopIpcClient::new(Some(PathBuf::from("/unused/socket")))
                .expect("construct IPC client")
        };
        let client = new_client();
        let ids = [
            client.request("status"),
            client.clone().request("status"),
            new_client().request("status"),
        ];
        let ids: std::collections::HashSet<_> = ids
            .iter()
            .map(|request| {
                tuya_domain::RequestId::new(request["id"].as_str().expect("request id"))
                    .expect("valid IPC identifier")
            })
            .collect();
        assert_eq!(ids.len(), 3);
    }
}
