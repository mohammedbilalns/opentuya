//! Adapter event and error types shared by simulated and future device adapters.

use crate::id::{ChannelId, DeviceId};
use crate::model::{ConnectionState, PropertyValue};
use std::error::Error;
use std::fmt;

/// Event emitted when a device reports state or changes connection status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceEvent {
    Reported {
        event_id: u64,
        device_id: DeviceId,
        channel_id: ChannelId,
        dp: u16,
        value: PropertyValue,
        observed_ms: u64,
    },
    ConnectionChanged {
        event_id: u64,
        device_id: DeviceId,
        state: ConnectionState,
        at_ms: u64,
    },
}

impl DeviceEvent {
    pub fn event_id(&self) -> u64 {
        match self {
            Self::Reported { event_id, .. } | Self::ConnectionChanged { event_id, .. } => *event_id,
        }
    }

    pub fn device_id(&self) -> &DeviceId {
        match self {
            Self::Reported { device_id, .. } | Self::ConnectionChanged { device_id, .. } => {
                device_id
            }
        }
    }
}

/// Errors produced by adapter operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterError {
    UnknownDevice(DeviceId),
    UnknownChannel {
        device_id: DeviceId,
        channel_id: ChannelId,
    },
    Offline(DeviceId),
    Locked(DeviceId),
    Connecting(DeviceId),
    Unsupported(DeviceId),
    ReadOnlyChannel {
        device_id: DeviceId,
        channel_id: ChannelId,
    },
    UnverifiedMapping {
        device_id: DeviceId,
        channel_id: ChannelId,
    },
    InvalidValue {
        device_id: DeviceId,
        channel_id: ChannelId,
    },
    QueueFull {
        limit: usize,
    },
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownDevice(id) => write!(f, "unknown device {id}"),
            Self::UnknownChannel {
                device_id,
                channel_id,
            } => write!(f, "unknown channel {channel_id} on device {device_id}"),
            Self::Offline(id) => write!(f, "device {id} is offline"),
            Self::Locked(id) => write!(f, "device {id} credentials are locked"),
            Self::Connecting(id) => write!(f, "device {id} is still connecting"),
            Self::Unsupported(id) => write!(f, "device {id} is unsupported"),
            Self::ReadOnlyChannel {
                device_id,
                channel_id,
            } => write!(f, "channel {channel_id} on device {device_id} is read-only"),
            Self::UnverifiedMapping {
                device_id,
                channel_id,
            } => write!(
                f,
                "channel {channel_id} on device {device_id} lacks a verified write mapping"
            ),
            Self::InvalidValue {
                device_id,
                channel_id,
            } => write!(
                f,
                "value type is invalid for channel {channel_id} on device {device_id}"
            ),
            Self::QueueFull { limit } => write!(f, "adapter event queue reached limit of {limit}"),
        }
    }
}

impl Error for AdapterError {}
