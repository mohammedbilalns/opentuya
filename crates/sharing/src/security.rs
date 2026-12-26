//! Origin validation, constant-time CSRF checks, and bounded login/redemption rate limiting.

use crate::error::SharingError;
use std::collections::BTreeMap;
use subtle::ConstantTimeEq;

/// Validate `Origin` header and constant-time CSRF token for state-changing requests.
pub fn validate_origin_and_csrf(
    expected_origin: &str,
    request_origin: Option<&str>,
    session_csrf: &str,
    request_csrf: Option<&str>,
) -> Result<(), SharingError> {
    let Some(origin) = request_origin else {
        return Err(SharingError::OriginMismatch);
    };
    if origin != expected_origin {
        return Err(SharingError::OriginMismatch);
    }
    let Some(token) = request_csrf else {
        return Err(SharingError::CsrfMismatch);
    };
    let ok: bool = session_csrf.as_bytes().ct_eq(token.as_bytes()).into();
    if !ok {
        return Err(SharingError::CsrfMismatch);
    }
    Ok(())
}

struct WindowEntry {
    window_start_ms: u64,
    attempts: u32,
}

/// Bounded fixed-window rate limiter for login and invitation redemption endpoints.
pub struct RateLimiter {
    max_attempts: u32,
    window_ms: u64,
    max_keys: usize,
    entries: BTreeMap<String, WindowEntry>,
}

impl RateLimiter {
    pub fn new(max_attempts: u32, window_ms: u64, max_keys: usize) -> Self {
        Self {
            max_attempts: max_attempts.max(1),
            window_ms: window_ms.max(1),
            max_keys: max_keys.max(1),
            entries: BTreeMap::new(),
        }
    }

    /// Record one attempt for `key` at `now_ms`; returns `RateLimited` when over budget.
    pub fn check_and_record(&mut self, key: &str, now_ms: u64) -> Result<(), SharingError> {
        // Evict expired entries when approaching max tracked keys.
        if self.entries.len() >= self.max_keys && !self.entries.contains_key(key) {
            let window = self.window_ms;
            self.entries
                .retain(|_, entry| now_ms.saturating_sub(entry.window_start_ms) < window);
            if self.entries.len() >= self.max_keys {
                return Err(SharingError::RateLimited {
                    retry_after_ms: self.window_ms,
                });
            }
        }

        let entry = self.entries.entry(key.to_owned()).or_insert(WindowEntry {
            window_start_ms: now_ms,
            attempts: 0,
        });
        let elapsed = now_ms.saturating_sub(entry.window_start_ms);
        if elapsed >= self.window_ms {
            entry.window_start_ms = now_ms;
            entry.attempts = 0;
        }
        if entry.attempts >= self.max_attempts {
            return Err(SharingError::RateLimited {
                retry_after_ms: self.window_ms.saturating_sub(elapsed),
            });
        }
        entry.attempts = entry.attempts.saturating_add(1);
        Ok(())
    }
}
