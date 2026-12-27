//! Optional Tuya Cloud account isolation, sync, fallback, and native sharing helpers.

pub mod account;
pub mod native_sharing;
pub mod openapi;
pub mod sync;

pub use account::{
    AccountKey, AccountTokenRegistry, AccountTokens, CapabilityStatus, CapabilityTable,
    CloudCapability, CloudError, DeveloperConfig,
};
pub use native_sharing::{
    MembershipDomain, NativeMemberRecord, NativeMutationGates, NativeSectionMode,
    NativeSharingProvider, VENDOR_APP_FALLBACK_HINT, disconnect_cloud_account,
    explain_native_denial, invite_native_member_with_readback, native_section_mode,
    remove_native_member_with_readback, update_native_role_with_readback,
};
pub use openapi::{
    CloudCredentials, CurlOpenApiClient, EMPTY_BODY_SHA256, OpenApiHttp,
    fetch_devices_as_tinytuya_json, region_endpoint, sign_get_request,
};
pub use sync::{
    CloudSyncSource, FallbackDecision, LocalDeviceState, ResyncReport, SyncPage, SyncSnapshot,
    UpstreamDevice, decide_cloud_fallback, fetch_all_pages, match_upstream_to_local,
    resync_preserving_local,
};
