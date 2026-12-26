//! Synchronous Unix socket IPC client for the GTK4 desktop UI (no Tokio runtime needed).

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tuya_ipc::{PROTOCOL_VERSION, default_socket_path};

const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(15);
static REQ_SEQ: AtomicU64 = AtomicU64::new(1);

/// Lightweight handle to `tuyad`'s private Unix socket.
#[derive(Debug, Clone)]
pub struct DesktopIpcClient {
    socket_path: PathBuf,
}

impl DesktopIpcClient {
    pub fn new(socket_path: Option<PathBuf>) -> Result<Self, String> {
        let resolved = match socket_path {
            Some(path) => path,
            None => {
                default_socket_path().map_err(|e| format!("cannot resolve socket path: {e}"))?
            }
        };
        Ok(Self {
            socket_path: resolved,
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
        let seq = REQ_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut req = json!({
            "v": PROTOCOL_VERSION,
            "id": format!("desk_{seq}"),
            "op": op,
        });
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

        let mut stream = UnixStream::connect(&self.socket_path).map_err(|e| {
            format!(
                "Cannot connect to tuyad at {}: {e}",
                self.socket_path.display()
            )
        })?;
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

        let mut encoded = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        encoded.push(b'\n');
        stream
            .write_all(&encoded)
            .map_err(|e| format!("IPC write failed: {e}"))?;
        stream
            .flush()
            .map_err(|e| format!("IPC flush failed: {e}"))?;

        let mut reader = BufReader::new(stream.take(MAX_RESPONSE_BYTES));
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| format_read_error(&e, IO_TIMEOUT))?;
        if line.trim().is_empty() {
            return Err("tuyad closed the connection without responding".to_owned());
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
        let resp = self.call("ui.snapshot", home, None, None, None, None, None)?;
        resp.get("data")
            .cloned()
            .ok_or_else(|| "daemon snapshot missing data payload".to_owned())
    }
}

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
}
