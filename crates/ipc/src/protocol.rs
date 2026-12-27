//! Newline-delimited JSON IPC protocol v1, bounds, and peer UID checks.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tuya_domain::RequestId;

/// Supported IPC wire protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum request frame size in bytes (excluding trailing newline).
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Bounded snapshot response, including larger homes and recent audit history.
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Default bounded per-subscriber queue depth so slow clients cannot stall processing.
pub const DEFAULT_SUBSCRIBER_QUEUE: usize = 32;

/// Stable error codes returned over IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Forbidden,
    Offline,
    Unsupported,
    RevisionConflict,
    Busy,
    InvalidValue,
    AmbiguousName,
    MalformedJson,
    UnsupportedVersion,
    FrameTooLarge,
    InvalidRequestId,
    NotFound,
    InternalError,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Forbidden => "forbidden",
            Self::Offline => "offline",
            Self::Unsupported => "unsupported",
            Self::RevisionConflict => "revision_conflict",
            Self::Busy => "busy",
            Self::InvalidValue => "invalid_value",
            Self::AmbiguousName => "ambiguous_name",
            Self::MalformedJson => "malformed_json",
            Self::UnsupportedVersion => "unsupported_version",
            Self::FrameTooLarge => "frame_too_large",
            Self::InvalidRequestId => "invalid_request_id",
            Self::NotFound => "not_found",
            Self::InternalError => "internal_error",
        }
    }
}

/// Client request envelope sent as one newline-delimited JSON line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcRequest {
    pub v: u32,
    pub id: String,
    pub op: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_cursor: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

/// Construct a standard protocol error JSON frame.
pub fn error_frame(id: Option<&str>, code: ErrorCode, message: impl Into<String>) -> Value {
    json!({
        "v": PROTOCOL_VERSION,
        "event": "error",
        "id": id.unwrap_or(""),
        "code": code.as_str(),
        "message": message.into(),
    })
}

/// Validate a raw JSON line into an [`IpcRequest`], returning structured protocol errors.
pub fn parse_request_line(line: &str) -> Result<IpcRequest, Value> {
    let raw: Value = serde_json::from_str(line).map_err(|err| {
        error_frame(
            None,
            ErrorCode::MalformedJson,
            format!("malformed JSON request: {err}"),
        )
    })?;
    let id_hint = raw.get("id").and_then(Value::as_str).map(str::to_owned);
    let version = raw.get("v").and_then(Value::as_u64);
    if version != Some(u64::from(PROTOCOL_VERSION)) {
        return Err(error_frame(
            id_hint.as_deref(),
            ErrorCode::UnsupportedVersion,
            format!("unsupported protocol version {version:?}; expected {PROTOCOL_VERSION}"),
        ));
    }
    let req: IpcRequest = serde_json::from_value(raw).map_err(|err| {
        error_frame(
            id_hint.as_deref(),
            ErrorCode::MalformedJson,
            format!("invalid request envelope: {err}"),
        )
    })?;
    if RequestId::new(req.id.clone()).is_err() {
        return Err(error_frame(
            Some(&req.id),
            ErrorCode::InvalidRequestId,
            "request id must be non-empty ASCII [A-Za-z0-9_-]",
        ));
    }
    Ok(req)
}

/// Errors returned while reading a bounded line frame.
#[derive(Debug)]
pub enum FrameReadError {
    Io(io::Error),
    TooLarge { limit: usize },
    InvalidUtf8,
}

/// Read one newline-delimited frame without allocating past `limit` bytes.
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> Result<Option<String>, FrameReadError> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().await.map_err(FrameReadError::Io)?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|b| *b == b'\n') {
            if buf.len().saturating_add(pos) > limit {
                reader.consume(pos + 1);
                return Err(FrameReadError::TooLarge { limit });
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            break;
        }
        let len = available.len();
        if buf.len().saturating_add(len) > limit {
            reader.consume(len);
            return Err(FrameReadError::TooLarge { limit });
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|_| FrameReadError::InvalidUtf8)
}

/// Reject peers running under a different Linux UID.
pub fn validate_peer_uid(actual_uid: u32, expected_uid: u32) -> Result<(), ErrorCode> {
    if actual_uid == expected_uid {
        Ok(())
    } else {
        Err(ErrorCode::Forbidden)
    }
}

/// Return the current process UID without unsafe code via `/proc/self`.
pub fn current_uid() -> io::Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}
