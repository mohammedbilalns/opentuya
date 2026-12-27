//! Async Unix socket IPC client for `tuyactl` and tests.

use crate::protocol::{FrameReadError, IpcRequest, MAX_RESPONSE_BYTES, read_bounded_line};
use serde_json::Value;
use std::io;
use std::path::Path;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// Send one request and read one JSON response frame.
pub async fn send_request(socket_path: &Path, request: &IpcRequest) -> io::Result<Value> {
    let stream = UnixStream::connect(socket_path).await?;
    let (read_half, mut write_half) = stream.into_split();
    let mut encoded = serde_json::to_vec(request)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    encoded.push(b'\n');
    write_half.write_all(&encoded).await?;
    write_half.flush().await?;

    let mut reader = BufReader::new(read_half);
    read_value(&mut reader).await
}

/// Open a dedicated subscription connection, returning the initial snapshot/resync and reader.
pub async fn open_subscription_stream(
    socket_path: &Path,
    request: &IpcRequest,
) -> io::Result<(Value, BufReader<tokio::net::unix::OwnedReadHalf>)> {
    let stream = UnixStream::connect(socket_path).await?;
    let (read_half, mut write_half) = stream.into_split();
    let mut encoded = serde_json::to_vec(request)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    encoded.push(b'\n');
    write_half.write_all(&encoded).await?;
    write_half.flush().await?;

    let mut reader = BufReader::new(read_half);
    let initial = read_value(&mut reader).await?;
    // Keep the stream open for updates until the caller drops its reader.
    write_half.forget();
    Ok((initial, reader))
}

/// Read the next JSON frame from an open subscription stream.
pub async fn read_value<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> io::Result<Value> {
    match read_bounded_line(reader, MAX_RESPONSE_BYTES).await {
        Ok(Some(line)) => serde_json::from_str(&line)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err)),
        Ok(None) => Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "connection closed by daemon",
        )),
        Err(FrameReadError::TooLarge { limit }) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("response frame exceeded {limit} bytes"),
        )),
        Err(FrameReadError::InvalidUtf8) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "response frame was not valid UTF-8",
        )),
        Err(FrameReadError::Io(err)) => Err(err),
    }
}
