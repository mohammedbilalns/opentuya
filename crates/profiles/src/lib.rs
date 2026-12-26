//! TOML device profile schema, validation, matching, and owner confirmation.

pub mod registry;
pub mod schema;

pub use registry::{
    CustomChannelProposal, InspectedChannel, InspectedProperty, ProfileInspection, ProfileRegistry,
    confirm_custom_mapping, inspect_profile,
};
pub use schema::{
    DeviceProfile, PROFILE_SCHEMA_VERSION, ProfileChannel, ProfileChannelKind, ProfileError,
    ProfileProperty, PropertyDataType, parse_profile, validate_profile,
};
