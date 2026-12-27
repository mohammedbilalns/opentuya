//! Private Unix socket IPC protocol, server, client, and fake-adapter state.

pub mod client;
pub mod protocol;
pub mod server;
pub mod service;
pub mod socket;

pub use client::{open_subscription_stream, read_value, send_request};
pub use protocol::{
    DEFAULT_SUBSCRIBER_QUEUE, ErrorCode, FrameReadError, IpcRequest, MAX_FRAME_BYTES,
    MAX_RESPONSE_BYTES, PROTOCOL_VERSION, current_uid, error_frame, parse_request_line,
    read_bounded_line, validate_peer_uid,
};
pub use server::{AsyncIpcHandler, Updates, serve_handler_listener, serve_listener};
pub use service::{GroupEntry, IpcState};
pub use socket::{bind_private_socket, default_socket_path};
