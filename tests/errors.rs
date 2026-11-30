//! External-crate error-surface tests (`foundation/errors-retries` R1).
//!
//! These run in a downstream crate (`b2_sdk::…`) so they prove the public shape: a one-pointer-wide
//! `Error`, `Send + Sync + 'static`, and a `#[non_exhaustive]` `ErrorKind` whose `match` must carry a
//! wildcard arm. The classification accessors (R2–R4) are exercised in-crate.

use b2_sdk::transport::host::{self, HostPolicy};
use b2_sdk::{Error, ErrorKind};

#[test]
fn r1_error_is_at_most_one_pointer_wide() {
    assert!(
        std::mem::size_of::<Error>() <= 16,
        "Error must be <= 16 bytes (a boxed inner); got {}",
        std::mem::size_of::<Error>()
    );
}

#[test]
fn r1_error_is_send_sync_static() {
    fn assert_send_sync_static<T: Send + Sync + 'static>() {}
    assert_send_sync_static::<Error>();
}

#[test]
fn r1_error_kind_match_from_downstream_needs_wildcard() {
    // A public call that yields an Error without a network or credentials.
    let err: Error = host::validate("http://look-alike.example", HostPolicy::Strict).unwrap_err();

    // Because ErrorKind is #[non_exhaustive], a downstream match without this wildcard arm would not
    // compile — that is exactly what R1 pins.
    let label = match err.kind() {
        ErrorKind::Api => "api",
        ErrorKind::Transport => "transport",
        ErrorKind::Timeout => "timeout",
        ErrorKind::ChecksumMismatch => "checksum",
        ErrorKind::InvalidUrlHost => "host",
        ErrorKind::InvalidConfig => "config",
        ErrorKind::Serialization => "serialization",
        ErrorKind::StreamIo => "stream",
        _ => "a-future-kind",
    };

    assert_eq!(label, "host");
    assert_eq!(err.kind(), ErrorKind::InvalidUrlHost);
    assert!(!err.is_retryable(), "an invalid host is permanent");
}
