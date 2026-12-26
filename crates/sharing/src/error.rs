//! Typed errors for shared-server config, OIDC, sessions, CSRF, and rate limiting.

use std::error::Error;
use std::fmt;

/// Errors returned by sharing and identity checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharingError {
    MissingBindAddress,
    MissingHttpsConfig,
    InvalidHttpsConfig(String),
    InvalidOidcConfig(String),
    ReservedLocalIssuer,
    StateMismatch,
    TokenVerificationFailed(String),
    IdpUnavailable(String),
    LocalApprovalRequired,
    SessionInvalidOrExpired,
    OriginMismatch,
    CsrfMismatch,
    RateLimited { retry_after_ms: u64 },
    Forbidden,
    AuthenticationRequired,
    PreviewConfirmationRequired,
    InvitationInvalidOrExpired,
    IssuerAuthorityRevoked,
    InvalidOwnershipTransfer(String),
    Storage(String),
    EntropyFailure(String),
}

impl fmt::Display for SharingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBindAddress => {
                f.write_str("enabling the web listener requires an explicit bind address")
            }
            Self::MissingHttpsConfig => {
                f.write_str("enabling the web listener requires explicit HTTPS configuration")
            }
            Self::InvalidHttpsConfig(msg) => write!(f, "invalid HTTPS configuration: {msg}"),
            Self::InvalidOidcConfig(msg) => write!(f, "invalid OIDC configuration: {msg}"),
            Self::ReservedLocalIssuer => {
                f.write_str("the reserved local issuer cannot be used for external web login")
            }
            Self::StateMismatch => f.write_str("OIDC login state parameter did not match"),
            Self::TokenVerificationFailed(msg) => write!(f, "OIDC token rejected: {msg}"),
            Self::IdpUnavailable(msg) => write!(f, "identity provider unavailable: {msg}"),
            Self::LocalApprovalRequired => {
                f.write_str("first web owner must be linked through local approval")
            }
            Self::SessionInvalidOrExpired => f.write_str("session is missing, expired, or revoked"),
            Self::OriginMismatch => f.write_str("request origin does not match configured origin"),
            Self::CsrfMismatch => f.write_str("CSRF token is missing or invalid"),
            Self::RateLimited { retry_after_ms } => {
                write!(f, "too many attempts; retry after {retry_after_ms}ms")
            }
            Self::Forbidden => f.write_str("actor lacks authority for this home action"),
            Self::AuthenticationRequired => {
                f.write_str("authentication is required before redeeming an invitation")
            }
            Self::PreviewConfirmationRequired => {
                f.write_str("inviter must review and confirm the exact grant preview first")
            }
            Self::InvitationInvalidOrExpired => {
                f.write_str("invitation is invalid, expired, revoked, or already redeemed")
            }
            Self::IssuerAuthorityRevoked => {
                f.write_str("invitation issuer no longer holds authority to grant this role")
            }
            Self::InvalidOwnershipTransfer(msg) => {
                write!(f, "invalid ownership transfer: {msg}")
            }
            Self::Storage(msg) => write!(f, "sharing storage error: {msg}"),
            Self::EntropyFailure(msg) => write!(f, "secure random generation failed: {msg}"),
        }
    }
}

impl Error for SharingError {}
