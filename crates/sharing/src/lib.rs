//! Opt-in shared web listener configuration, OIDC PKCE verification, sessions, and CSRF.

pub mod config;
pub mod error;
pub mod oidc;
pub mod security;
pub mod sessions;

pub use config::{HttpsConfig, ListenerDecision, WebListenerConfig, validate_listener_config};
pub use error::SharingError;
pub use oidc::{
    BoundIdentity, OidcConfig, PendingLogin, begin_pkce_login, link_web_owner,
    verify_callback_token,
};
pub use security::{RateLimiter, validate_origin_and_csrf};
pub use sessions::{
    IssuedSession, SESSION_COOKIE_NAME, issue_session, revoke_session, token_digest,
    validate_session,
};
