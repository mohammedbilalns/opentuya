//! Opt-in shared web listener, OIDC PKCE, sessions, roles, invites, and mobile web API.

pub mod config;
pub mod error;
pub mod invitations;
pub mod membership;
pub mod oidc;
pub mod permissions;
pub mod security;
pub mod sessions;
pub mod web_api;
pub mod web_views;

pub use config::{HttpsConfig, ListenerDecision, WebListenerConfig, validate_listener_config};
pub use error::SharingError;
pub use invitations::{
    ChannelGrantSelection, InvitationPreview, IssuedInvitation, RedeemedMembership,
    create_invitation, redeem_invitation, sanitize_invite_url, snapshot_room_grants,
};
pub use membership::{RevocationEffect, revoke_member, transfer_ownership};
pub use oidc::{
    BoundIdentity, OidcConfig, PendingLogin, begin_pkce_login, link_web_owner,
    verify_callback_token,
};
pub use permissions::{GrantAccess, HomeAction, HomeRole, InviteRole, authorize, lookup_home_role};
pub use security::{RateLimiter, validate_origin_and_csrf};
pub use sessions::{
    IssuedSession, SESSION_COOKIE_NAME, issue_session, revoke_session, token_digest,
    validate_session,
};
pub use web_api::{
    BroadcastEvent, ControlOutcome, WebAppState, WebControlBackend, allow_event_delivery,
    build_web_router,
};
pub use web_views::{
    AuditSummaryDto, ChannelViewDto, GroupSummaryDto, HomeDetailSummaryDto, HomeSummaryDto,
    list_filtered_summary, list_user_homes,
};
