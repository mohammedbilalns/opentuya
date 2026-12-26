//! OpenID Connect PKCE setup, claim verification via `openidconnect`, and local owner linking.

use crate::error::SharingError;
use openidconnect::core::{CoreIdToken, CoreJsonWebKeySet};
use openidconnect::{
    ClientId, CsrfToken, IdTokenVerifier, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use subtle::ConstantTimeEq;
use tuya_domain::UserId;
use tuya_storage::LOCAL_OWNER_ISSUER;

/// OIDC relying-party configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcConfig {
    pub issuer_url: String,
    pub client_id: String,
    pub redirect_uri: String,
}

impl OidcConfig {
    pub fn validate(&self) -> Result<(IssuerUrl, ClientId, RedirectUrl), SharingError> {
        if self.issuer_url == LOCAL_OWNER_ISSUER {
            return Err(SharingError::ReservedLocalIssuer);
        }
        if !self.issuer_url.starts_with("https://") {
            return Err(SharingError::InvalidOidcConfig(
                "issuer_url must use https://".to_owned(),
            ));
        }
        if self.client_id.trim().is_empty() {
            return Err(SharingError::InvalidOidcConfig(
                "client_id must not be empty".to_owned(),
            ));
        }
        if !self.redirect_uri.starts_with("https://") {
            return Err(SharingError::InvalidOidcConfig(
                "redirect_uri must use https://".to_owned(),
            ));
        }
        let issuer = IssuerUrl::new(self.issuer_url.clone())
            .map_err(|e| SharingError::InvalidOidcConfig(e.to_string()))?;
        let client_id = ClientId::new(self.client_id.clone());
        let redirect_uri = RedirectUrl::new(self.redirect_uri.clone())
            .map_err(|e| SharingError::InvalidOidcConfig(e.to_string()))?;
        Ok((issuer, client_id, redirect_uri))
    }
}

/// Generated authorization-code + PKCE (S256) challenge artifacts.
pub struct PendingLogin {
    pub pkce_challenge: PkceCodeChallenge,
    pub pkce_verifier: PkceCodeVerifier,
    pub state: CsrfToken,
    pub nonce: Nonce,
}

/// Start an authorization-code flow with S256 PKCE, random state, and random nonce.
pub fn begin_pkce_login(cfg: &OidcConfig) -> Result<PendingLogin, SharingError> {
    cfg.validate()?;
    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
    Ok(PendingLogin {
        pkce_challenge,
        pkce_verifier,
        state: CsrfToken::new_random(),
        nonce: Nonce::new_random(),
    })
}

/// Verified external account identity bound strictly to `(issuer, subject)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundIdentity {
    pub issuer: String,
    pub subject: String,
}

/// Validate state, issuer, audience, signature, and nonce using `openidconnect`.
pub fn verify_callback_token(
    cfg: &OidcConfig,
    jwks: &CoreJsonWebKeySet,
    pending: &PendingLogin,
    returned_state: &str,
    id_token: &CoreIdToken,
) -> Result<BoundIdentity, SharingError> {
    let (issuer, client_id, _) = cfg.validate()?;
    let state_ok: bool = pending
        .state
        .secret()
        .as_bytes()
        .ct_eq(returned_state.as_bytes())
        .into();
    if !state_ok {
        return Err(SharingError::StateMismatch);
    }

    let verifier = IdTokenVerifier::new_public_client(client_id, issuer, jwks.clone())
        .require_issuer_match(true)
        .require_audience_match(true);
    let claims = id_token
        .claims(&verifier, &pending.nonce)
        .map_err(|err| SharingError::TokenVerificationFailed(err.to_string()))?;

    let iss = claims.issuer().as_str().to_owned();
    if iss == LOCAL_OWNER_ISSUER {
        return Err(SharingError::ReservedLocalIssuer);
    }
    Ok(BoundIdentity {
        issuer: iss,
        subject: claims.subject().as_str().to_owned(),
    })
}

/// Link the first web owner ONLY through explicit local approval (never anonymous first visit).
pub fn link_web_owner(
    conn: &mut Connection,
    identity: &BoundIdentity,
    display_name: &str,
    local_approved: bool,
    now_ms: u64,
) -> Result<UserId, SharingError> {
    if identity.issuer == LOCAL_OWNER_ISSUER {
        return Err(SharingError::ReservedLocalIssuer);
    }
    if !local_approved {
        return Err(SharingError::LocalApprovalRequired);
    }

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT id FROM users WHERE issuer = ?1 AND subject = ?2;",
            params![identity.issuer, identity.subject],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let user_raw = match existing {
        Some(id) => id,
        None => {
            let new_id = format!(
                "usr_web_{:016x}",
                fnv1a(&identity.issuer, &identity.subject)
            );
            tx.execute(
                "INSERT INTO users (id, name, issuer, subject) VALUES (?1, ?2, ?3, ?4);",
                params![new_id, display_name, identity.issuer, identity.subject],
            )
            .map_err(|e| SharingError::Storage(e.to_string()))?;
            new_id
        }
    };
    let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
    tx.execute(
        "INSERT INTO audit_events (home_id, actor_id, action, target_id, outcome, created_ms)
         SELECT id, ?1, 'owner.web_link', ?1, 'approved', ?2 FROM homes LIMIT 1;",
        params![user_raw, now],
    )
    .map_err(|e| SharingError::Storage(e.to_string()))?;
    tx.commit()
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    UserId::new(user_raw).map_err(|e| SharingError::Storage(e.to_string()))
}

fn fnv1a(a: &str, b: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in a.bytes().chain(std::iter::once(0)).chain(b.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}
