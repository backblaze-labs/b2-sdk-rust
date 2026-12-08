//! Retry defaults, call classes and the backoff arithmetic (`foundation/errors-retries` R5, R6, R8).
//!
//! Defaults follow the Core SDKs page §9, which wins over blazer for this SDK: 5 tries for API
//! calls and 20 for transfers, 1s base backoff doubling to a 64s cap with +/-10% jitter, and a
//! `Retry-After` clamped to 64s (blazer uses 500ms/30s). See `docs/b2-contracts.md`.

use std::time::Duration;

/// The retry budget category for an operation. Match with a wildcard so a
/// dependency enabling Preview can add a category without breaking the match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CallClass {
    /// A JSON API call. 5 tries.
    Api,
    /// A transfer. 20 tries.
    Transfer,
    /// A Preview upload. 20 tries.
    #[cfg(feature = "unstable-data-plane")]
    Upload,
}

/// Whether a call may be safely replayed. Drives the narrowed retry set for non-idempotent calls
/// (R8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Idempotency {
    /// Safe to replay: retried on the full transient set (R3).
    Idempotent,
    /// Unsafe to replay: retried only on a pre-transmission failure or an explicit 408/429/503 (R8).
    NonIdempotent,
}

/// B2 methods that are safe to replay, copied from blazer's `Idempotent` set (`base/base.go`). An
/// unknown method defaults to non-idempotent (R8). `b2_finish_large_file` is deliberately absent: it
/// is reconciled instead (R9).
const IDEMPOTENT_METHODS: &[&str] = &[
    "b2_authorize_account",
    "b2_list_buckets",
    "b2_list_keys",
    "b2_list_file_names",
    "b2_list_file_versions",
    "b2_list_unfinished_large_files",
    "b2_list_parts",
    "b2_get_file_info",
    "b2_download_file_by_id",
    "b2_download_file_by_name",
    "b2_get_upload_url",
    "b2_get_upload_part_url",
    "b2_get_download_authorization",
    "b2_get_bucket_notification_rules",
    "b2_set_bucket_notification_rules",
    "b2_copy_part",
    "b2_update_file_legal_hold",
    "b2_update_file_retention",
];

/// Classifies a B2 method as idempotent or not (R8). Unknown methods default to non-idempotent.
pub fn idempotency_of(method: &str) -> Idempotency {
    if IDEMPOTENT_METHODS.contains(&method) {
        Idempotency::Idempotent
    } else {
        Idempotency::NonIdempotent
    }
}

/// The retry/backoff configuration. Constructed once per client; cheap to copy.
/// Start with `RetryPolicy::default()` and assign the fields you need.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct RetryPolicy {
    /// Total tries for an API call (R5).
    pub api_tries: u32,
    /// Total tries for a download or upload (R5).
    pub transfer_tries: u32,
    /// How many fresh upload URLs an upload may fetch before giving up (R7).
    #[cfg(feature = "unstable-data-plane")]
    pub upload_url_attempts: u32,
    /// First backoff delay; doubles each try (R5).
    pub base: Duration,
    /// Backoff ceiling, and the `Retry-After` clamp (R5, R6).
    pub cap: Duration,
    /// Multiplicative jitter width, e.g. 0.10 for +/-10% (R5).
    pub jitter_frac: f64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            api_tries: 5,
            transfer_tries: 20,
            #[cfg(feature = "unstable-data-plane")]
            upload_url_attempts: 5,
            base: Duration::from_secs(1),
            cap: Duration::from_secs(64),
            jitter_frac: 0.10,
        }
    }
}

impl RetryPolicy {
    /// The total try budget for `class` (R5).
    pub fn tries(&self, class: CallClass) -> u32 {
        match class {
            CallClass::Api => self.api_tries,
            CallClass::Transfer => self.transfer_tries,
            #[cfg(feature = "unstable-data-plane")]
            CallClass::Upload => self.transfer_tries,
        }
    }

    /// The un-jittered backoff before the retry that follows `failed_try` (1-based): `base * 2^(n-1)`
    /// clamped to `cap` (R5).
    pub fn backoff(&self, failed_try: u32) -> Duration {
        let shift = failed_try.saturating_sub(1).min(63);
        let base_ms = self.base.as_millis() as u64;
        let cap_ms = self.cap.as_millis() as u64;
        let scaled = base_ms.saturating_mul(1u64 << shift).min(cap_ms);
        Duration::from_millis(scaled)
    }

    /// Applies jitter to a backoff: `delay * (1 - frac + 2*frac*unit)` for `unit` in `[0, 1)`, so the
    /// result lies in `[0.9, 1.1) * delay`, and is clamped so the final sleep never exceeds `cap`
    /// (R5).
    pub fn jittered(&self, delay: Duration, unit: f64) -> Duration {
        let mult = (1.0 - self.jitter_frac) + 2.0 * self.jitter_frac * unit.clamp(0.0, 1.0);
        let jittered_ms = (delay.as_millis() as f64 * mult) as u64;
        let cap_ms = self.cap.as_millis() as u64;
        Duration::from_millis(jittered_ms.min(cap_ms))
    }

    /// The sleep for a server `Retry-After` of `secs` seconds, clamped to `cap` (R6).
    pub fn retry_after_sleep(&self, secs: u64) -> Duration {
        Duration::from_secs(secs).min(self.cap)
    }
}

/// A `Retry-After` is honored only on 408, 429 and 5xx; a 4xx with one stays permanent (R6).
pub(crate) fn honors_retry_after(status: u16) -> bool {
    status == 408 || status == 429 || (500..=599).contains(&status)
}

/// A tiny seedable xorshift64 jitter source. Each retry loop owns its own, so concurrent operations
/// never share backoff state (R10); no external RNG dependency is pulled in for a +/-10% spread.
#[derive(Debug)]
pub(crate) struct Jitter(u64);

impl Jitter {
    /// Seeds the generator; any seed (including 0) yields a usable stream.
    pub fn new(seed: u64) -> Self {
        let state = seed ^ 0x9E37_79B9_7F4A_7C15;
        // Xorshift cannot advance from a zero state.
        Self(state.max(1))
    }

    /// The next jitter unit in `[0, 1)`.
    pub fn next_unit(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        // Top 53 bits give a uniform double in [0, 1).
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::Jitter;

    #[test]
    fn xorshift64_draws_use_the_high_53_bits_of_successive_states() {
        // Start at the canonical xorshift64 state 1, independent of SDK seed mixing.
        let mut jitter = Jitter(1);
        for numerator in [528_452_u64, 562_984_862_711_842, 5_457_771_808_805_060] {
            assert_eq!(jitter.next_unit(), numerator as f64 / (1_u64 << 53) as f64);
        }
    }
}
