//! Opaque server-side sessions storing only SHA-256 digests in SQLite.

use crate::error::SharingError;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use tuya_domain::UserId;

/// Cookie name for authenticated browser sessions.
pub const SESSION_COOKIE_NAME: &str = "tuyad_session";

/// Issued opaque session returned to the HTTP response layer once.
pub struct IssuedSession {
    pub raw_token: String,
    pub csrf_token: String,
    pub expires_ms: u64,
    pub set_cookie_header: String,
}

/// Hash an opaque session token before persisting or looking it up.
pub fn token_digest(raw_token: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(raw_token.as_bytes());
    hasher.finalize().into()
}

fn random_token_b64() -> Result<String, SharingError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| SharingError::EntropyFailure(e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Create an opaque expiring session; persists only its SHA-256 digest in SQLite.
pub fn issue_session(
    conn: &Connection,
    user_id: &UserId,
    now_ms: u64,
    ttl_secs: u64,
) -> Result<IssuedSession, SharingError> {
    let raw_token = random_token_b64()?;
    let csrf_token = random_token_b64()?;
    let digest = token_digest(&raw_token);
    let expires_ms = now_ms.saturating_add(ttl_secs.saturating_mul(1_000));
    let expires_i64 = i64::try_from(expires_ms).unwrap_or(i64::MAX);

    conn.execute(
        "INSERT INTO sessions (token_digest, user_id, expires_ms, revoked_ms)
         VALUES (?1, ?2, ?3, NULL);",
        params![digest.as_slice(), user_id.as_str(), expires_i64],
    )
    .map_err(|e| SharingError::Storage(e.to_string()))?;

    let set_cookie_header = format!(
        "{SESSION_COOKIE_NAME}={raw_token}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age={ttl_secs}"
    );
    Ok(IssuedSession {
        raw_token,
        csrf_token,
        expires_ms,
        set_cookie_header,
    })
}

/// Validate a presented opaque session token against expiry and server-side revocation.
pub fn validate_session(
    conn: &Connection,
    raw_token: &str,
    now_ms: u64,
) -> Result<UserId, SharingError> {
    let digest = token_digest(raw_token);
    let row: Option<(String, i64, Option<i64>)> = conn
        .query_row(
            "SELECT user_id, expires_ms, revoked_ms FROM sessions WHERE token_digest = ?1;",
            params![digest.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let Some((user_raw, expires_ms, revoked_ms)) = row else {
        return Err(SharingError::SessionInvalidOrExpired);
    };
    if revoked_ms.is_some() {
        return Err(SharingError::SessionInvalidOrExpired);
    }
    let expires = u64::try_from(expires_ms).unwrap_or(0);
    if now_ms >= expires {
        return Err(SharingError::SessionInvalidOrExpired);
    }
    UserId::new(user_raw).map_err(|e| SharingError::Storage(e.to_string()))
}

/// Revoke a session server-side (logout or forced invalidation).
pub fn revoke_session(conn: &Connection, raw_token: &str, now_ms: u64) -> Result<(), SharingError> {
    let digest = token_digest(raw_token);
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    conn.execute(
        "UPDATE sessions SET revoked_ms = ?1 WHERE token_digest = ?2 AND revoked_ms IS NULL;",
        params![now_i64, digest.as_slice()],
    )
    .map_err(|e| SharingError::Storage(e.to_string()))?;
    Ok(())
}
