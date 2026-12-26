//! Bounded exponential reconnect policy with deterministic jitter.

/// Configuration bounding reconnect attempts, backoff growth, and jitter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectPolicy {
    pub max_attempts: u32,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub max_jitter_ms: u64,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 5,
            base_delay_ms: 1_000,
            max_delay_ms: 30_000,
            max_jitter_ms: 250,
        }
    }
}

/// Decision produced after a failed connection attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectDecision {
    RetryAt {
        attempt: u32,
        delay_ms: u64,
        next_retry_ms: u64,
    },
    Exhausted {
        attempts: u32,
    },
}

/// Per-module reconnect attempt counter and next retry deadline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectTracker {
    policy: ReconnectPolicy,
    attempts: u32,
    next_retry_ms: Option<u64>,
    jitter_seed: u64,
}

impl ReconnectTracker {
    pub fn new(policy: ReconnectPolicy, jitter_seed: u64) -> Self {
        Self {
            policy,
            attempts: 0,
            next_retry_ms: None,
            jitter_seed,
        }
    }

    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn next_retry_ms(&self) -> Option<u64> {
        self.next_retry_ms
    }

    /// Record a connection failure and compute the next bounded retry instant.
    pub fn record_failure(&mut self, now_ms: u64) -> ReconnectDecision {
        if self.attempts >= self.policy.max_attempts {
            self.next_retry_ms = None;
            return ReconnectDecision::Exhausted {
                attempts: self.attempts,
            };
        }
        let attempt = self.attempts.saturating_add(1);
        self.attempts = attempt;

        let shift = attempt.saturating_sub(1).min(63);
        let factor = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
        let exp_delay = self
            .policy
            .base_delay_ms
            .saturating_mul(factor)
            .min(self.policy.max_delay_ms);
        let jitter = deterministic_jitter(self.jitter_seed, attempt, self.policy.max_jitter_ms);
        let delay_ms = exp_delay.saturating_add(jitter).min(
            self.policy
                .max_delay_ms
                .saturating_add(self.policy.max_jitter_ms),
        );
        let next_retry_ms = now_ms.saturating_add(delay_ms);
        self.next_retry_ms = Some(next_retry_ms);
        ReconnectDecision::RetryAt {
            attempt,
            delay_ms,
            next_retry_ms,
        }
    }

    /// Reset attempt count and retry deadline after successful communication.
    pub fn reset(&mut self) {
        self.attempts = 0;
        self.next_retry_ms = None;
    }

    pub fn is_due(&self, now_ms: u64) -> bool {
        self.next_retry_ms.is_some_and(|due| now_ms >= due)
    }
}

fn deterministic_jitter(seed: u64, attempt: u32, max_jitter_ms: u64) -> u64 {
    if max_jitter_ms == 0 {
        return 0;
    }
    // SplitMix64-style mixing yields reproducible per-device/per-attempt jitter without rand.
    let mut x = seed ^ u64::from(attempt).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    x % (max_jitter_ms.saturating_add(1))
}

pub(crate) fn seed_from_str(value: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in value.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}
