//! Async Unix socket server enforcing peer UID, frame bounds, and graceful shutdown.

use crate::protocol::{
    ErrorCode, FrameReadError, IpcRequest, MAX_FRAME_BYTES, error_frame, parse_request_line,
    read_bounded_line, validate_peer_uid,
};
use crate::service::IpcState;
use serde_json::Value;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Duration, timeout};

const MAX_CLIENTS: usize = 128;

/// Fixtures deliver deltas. Production coalesces complete committed snapshots.
pub enum Updates {
    Events(mpsc::Receiver<Value>),
    Snapshots(watch::Receiver<Arc<Value>>),
}

impl Updates {
    async fn next(&mut self) -> Option<Arc<Value>> {
        match self {
            Self::Events(rx) => rx.recv().await.map(Arc::new),
            Self::Snapshots(rx) => {
                rx.changed().await.ok()?;
                let snapshot = Arc::clone(&rx.borrow_and_update());
                // Closing a home stream revokes unread snapshots as well.
                rx.has_changed().ok()?;
                Some(snapshot)
            }
        }
    }
}

/// Async handler boundary for real daemon backends sharing the same private IPC server.
pub trait AsyncIpcHandler: Send + Sync + 'static {
    fn handle<'a>(
        &'a self,
        req: &'a IpcRequest,
    ) -> Pin<Box<dyn Future<Output = Value> + Send + 'a>>;

    /// Register and take the initial snapshot in the same serialized operation.
    fn subscribe(
        &self,
        req: &IpcRequest,
    ) -> impl Future<Output = Result<(Value, Updates), Value>> + Send {
        let error = error_frame(
            Some(&req.id),
            ErrorCode::Unsupported,
            "subscriptions unavailable",
        );
        std::future::ready(Err(error))
    }
}

/// Serve newline-delimited JSON requests using an arbitrary async backend handler.
pub async fn serve_handler_listener<H: AsyncIpcHandler>(
    listener: UnixListener,
    handler: Arc<H>,
    expected_uid: u32,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            _ = clients.join_next(), if !clients.is_empty() => {}
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            accepted = listener.accept(), if clients.len() < MAX_CLIENTS => {
                let (stream, _) = accepted?;
                let peer_uid = stream.peer_cred()?.uid();
                if validate_peer_uid(peer_uid, expected_uid).is_err() {
                    drop(stream);
                    continue;
                }
                let handler = Arc::clone(&handler);
                let client_shutdown = shutdown.clone();
                clients.spawn(async move {
                    let _ = handle_handler_client(stream, handler, client_shutdown).await;
                });
            }
        }
    }
    // Give in-flight writes an opportunity to commit before cancellation.
    let drain = async { while clients.join_next().await.is_some() {} };
    if timeout(Duration::from_secs(15), drain).await.is_err() {
        clients.shutdown().await;
    }
    Ok(())
}

async fn handle_handler_client<H: AsyncIpcHandler>(
    stream: UnixStream,
    handler: Arc<H>,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    loop {
        let line = tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return Ok(());
                }
                continue;
            }
            res = timeout(Duration::from_secs(30), read_bounded_line(&mut reader, MAX_FRAME_BYTES)) =>
                res.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?,
        };
        let raw_line = match line {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(()),
            Err(FrameReadError::TooLarge { limit }) => {
                let frame = error_frame(
                    None,
                    ErrorCode::FrameTooLarge,
                    format!("frame exceeded limit of {limit} bytes"),
                );
                let _ = write_json_line(&mut write_half, &frame).await;
                return Ok(());
            }
            Err(FrameReadError::InvalidUtf8) => {
                let frame =
                    error_frame(None, ErrorCode::MalformedJson, "frame must be valid UTF-8");
                let _ = write_json_line(&mut write_half, &frame).await;
                continue;
            }
            Err(FrameReadError::Io(err)) => return Err(err),
        };
        if raw_line.trim().is_empty() {
            continue;
        }
        let req = match parse_request_line(&raw_line) {
            Ok(req) => req,
            Err(err_frame) => {
                write_json_line(&mut write_half, &err_frame).await?;
                continue;
            }
        };
        if req.op == "subscribe" {
            let (initial, mut updates) = match handler.subscribe(&req).await {
                Ok(stream) => stream,
                Err(frame) => return write_json_line(&mut write_half, &frame).await,
            };
            write_json_line(&mut write_half, &initial).await?;
            let mut byte = [0_u8; 1];
            loop {
                tokio::select! {
                    _ = shutdown.changed() => return Ok(()),
                    // A dedicated stream takes no further requests. Observe EOF even
                    // if the home is idle so closed windows don't retain a task.
                    _ = reader.read(&mut byte) => return Ok(()),
                    update = updates.next() => match update {
                        Some(frame) => write_json_line(&mut write_half, &frame).await?,
                        None => return Ok(()),
                    }
                }
            }
        }
        let response = handler.handle(&req).await;
        write_json_line(&mut write_half, &response).await?;
    }
}

/// Serve newline-delimited JSON requests until `shutdown` becomes `true`.
pub async fn serve_listener(
    listener: UnixListener,
    state: Arc<Mutex<IpcState>>,
    expected_uid: u32,
    shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    serve_handler_listener(listener, state, expected_uid, shutdown).await
}

impl AsyncIpcHandler for Mutex<IpcState> {
    fn handle<'a>(
        &'a self,
        req: &'a IpcRequest,
    ) -> Pin<Box<dyn Future<Output = Value> + Send + 'a>> {
        let response = match self.lock() {
            Ok(mut state) => state.handle_request(req),
            Err(_) => error_frame(
                Some(&req.id),
                ErrorCode::InternalError,
                "daemon state unavailable",
            ),
        };
        Box::pin(std::future::ready(response))
    }

    async fn subscribe(&self, req: &IpcRequest) -> Result<(Value, Updates), Value> {
        let mut state = self.lock().map_err(|_| {
            error_frame(
                Some(&req.id),
                ErrorCode::InternalError,
                "daemon state unavailable",
            )
        })?;
        state
            .open_subscription(req)
            .map(|(frame, rx)| (frame, Updates::Events(rx)))
    }
}

async fn write_json_line<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    value: &serde_json::Value,
) -> io::Result<()> {
    let mut encoded =
        serde_json::to_vec(value).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if encoded.len() > crate::protocol::MAX_RESPONSE_BYTES {
        let frame = error_frame(
            value["id"].as_str(),
            ErrorCode::FrameTooLarge,
            "response exceeds 2 MiB",
        );
        encoded = serde_json::to_vec(&frame).map_err(io::Error::other)?;
    }
    encoded.push(b'\n');
    timeout(Duration::from_secs(5), async {
        writer.write_all(&encoded).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_snapshot_stream_discards_unread_values() {
        let (sender, receiver) = watch::channel(Arc::new(Value::Null));
        let mut updates = Updates::Snapshots(receiver);
        sender.send_replace(Arc::new(serde_json::json!({"cursor": 1})));
        drop(sender);
        assert!(updates.next().await.is_none());
    }
}
