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
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

/// Async handler boundary for real daemon backends sharing the same private IPC server.
pub trait AsyncIpcHandler: Send + Sync + 'static {
    fn handle<'a>(
        &'a self,
        req: &'a IpcRequest,
    ) -> Pin<Box<dyn Future<Output = Value> + Send + 'a>>;
}

/// Serve newline-delimited JSON requests using an arbitrary async backend handler.
pub async fn serve_handler_listener<H: AsyncIpcHandler>(
    listener: UnixListener,
    handler: Arc<H>,
    expected_uid: u32,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return Ok(());
                }
            }
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let peer_uid = stream.peer_cred()?.uid();
                if validate_peer_uid(peer_uid, expected_uid).is_err() {
                    drop(stream);
                    continue;
                }
                let handler = Arc::clone(&handler);
                let client_shutdown = shutdown.clone();
                tokio::spawn(async move {
                    let _ = handle_handler_client(stream, handler, client_shutdown).await;
                });
            }
        }
    }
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
            res = read_bounded_line(&mut reader, MAX_FRAME_BYTES) => res,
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
        let response = handler.handle(&req).await;
        write_json_line(&mut write_half, &response).await?;
    }
}

/// Serve newline-delimited JSON requests until `shutdown` becomes `true`.
pub async fn serve_listener(
    listener: UnixListener,
    state: Arc<Mutex<IpcState>>,
    expected_uid: u32,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return Ok(());
                }
            }
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let peer_uid = stream.peer_cred()?.uid();
                if validate_peer_uid(peer_uid, expected_uid).is_err() {
                    drop(stream);
                    continue;
                }
                let state = Arc::clone(&state);
                let client_shutdown = shutdown.clone();
                tokio::spawn(async move {
                    let _ = handle_client(stream, state, client_shutdown).await;
                });
            }
        }
    }
}

async fn handle_client(
    stream: UnixStream,
    state: Arc<Mutex<IpcState>>,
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
            res = read_bounded_line(&mut reader, MAX_FRAME_BYTES) => res,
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
            let sub = match state.lock() {
                Ok(mut guard) => guard.open_subscription(&req),
                Err(_) => Err(error_frame(
                    Some(&req.id),
                    ErrorCode::InternalError,
                    "daemon state unavailable",
                )),
            };
            let (initial, mut rx) = match sub {
                Ok(pair) => pair,
                Err(err_frame) => {
                    write_json_line(&mut write_half, &err_frame).await?;
                    continue;
                }
            };
            write_json_line(&mut write_half, &initial).await?;
            loop {
                tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            return Ok(());
                        }
                    }
                    ev = rx.recv() => match ev {
                        Some(payload) => write_json_line(&mut write_half, &payload).await?,
                        None => return Ok(()),
                    }
                }
            }
        }

        let response = match state.lock() {
            Ok(mut guard) => guard.handle_request(&req),
            Err(_) => error_frame(
                Some(&req.id),
                ErrorCode::InternalError,
                "daemon state unavailable",
            ),
        };
        write_json_line(&mut write_half, &response).await?;
    }
}

async fn write_json_line<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    value: &serde_json::Value,
) -> io::Result<()> {
    let mut encoded =
        serde_json::to_vec(value).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    encoded.push(b'\n');
    writer.write_all(&encoded).await?;
    writer.flush().await
}
