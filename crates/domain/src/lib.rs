//! Shared domain types, synthetic fixtures, fake adapter, and redacted trace helpers.

pub mod adapter_event;
pub mod clock;
pub mod fake_adapter;
pub mod fixtures;
pub mod id;
pub mod model;
pub mod trace;

pub use adapter_event::{AdapterError, DeviceEvent};
pub use clock::{Clock, FakeClock};
pub use fake_adapter::{FakeAdapter, MAX_PENDING_EVENTS};
pub use id::{
    ChannelId, DeviceId, DisplayName, HomeId, MAX_DISPLAY_NAME_CHARS, MAX_ID_LEN, RequestId,
    UserId, ValidationError,
};
pub use model::{
    Channel, ChannelKind, ConnectionState, Device, DomainError, Home, ObservationSource,
    ObservedState, PropertyValue, User,
};
