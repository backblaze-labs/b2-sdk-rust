//! The sleep seam, so tests drive backoff on a mock clock instead of real time
//! (`foundation/errors-retries` R5, R6).

use crate::transport::BoxFuture;
use std::time::Duration;

/// Where the retry executor's waits go. The production [`TokioSleeper`] waits on real time; a test
/// replaces it with a recorder so backoff is asserted exactly and instantly.
pub trait Sleeper: Send + Sync + std::fmt::Debug {
    /// Suspends for `duration`.
    fn sleep(&self, duration: Duration) -> BoxFuture<'_, ()>;
}

/// The real sleeper: `tokio::time::sleep`. Under `tokio::time::pause` this advances virtual time, so
/// even production code is testable without wall-clock waits.
#[derive(Debug, Default, Clone, Copy)]
pub struct TokioSleeper;

impl Sleeper for TokioSleeper {
    fn sleep(&self, duration: Duration) -> BoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(duration))
    }
}
