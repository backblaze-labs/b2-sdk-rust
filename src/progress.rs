//! Serialized progress delivery for one transfer.
use crate::Error;
use std::fmt;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::sync::Notify;

#[derive(Clone)]
pub(crate) struct Callback(Arc<dyn Fn(u64, Option<u64>) + Send + Sync + 'static>);
impl Callback {
    pub(crate) fn new(callback: impl Fn(u64, Option<u64>) + Send + Sync + 'static) -> Self {
        Self(Arc::new(callback))
    }
}
impl fmt::Debug for Callback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProgressCallback(..)")
    }
}

struct State {
    callback: Callback,
    done: AtomicU64,
    total: std::sync::Mutex<Option<u64>>,
    stopped: AtomicBool,
    finished: AtomicBool,
    thread: OnceLock<std::thread::Thread>,
    finished_notify: Notify,
}
impl State {
    fn wake(&self) {
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
    }
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.wake();
    }
    fn deliver(&self, done: u64) -> bool {
        let total = *self.total.lock().unwrap_or_else(|e| e.into_inner());
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (self.callback.0)(done, total);
        }))
        .is_ok()
    }
    fn run(self: Arc<Self>) {
        let _ = self.thread.set(std::thread::current());
        let mut delivered = 0;
        loop {
            if self.stopped.load(Ordering::Acquire) {
                // Read the final count after observing stop so earlier producer updates are visible.
                self.deliver(self.done.load(Ordering::Acquire));
                break;
            }
            let done = self.done.load(Ordering::Acquire);
            if done > delivered {
                if !self.deliver(done) {
                    break;
                }
                delivered = done;
            }
            // A callback may itself park and consume an earlier unpark; recheck before parking.
            if self.stopped.load(Ordering::Acquire) || self.done.load(Ordering::Acquire) > delivered
            {
                continue;
            }
            std::thread::park();
        }
        self.finished.store(true, Ordering::Release);
        self.finished_notify.notify_waiters();
    }
}

#[derive(Clone)]
pub(crate) struct Reporter(Arc<State>);
impl fmt::Debug for Reporter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProgressReporter(..)")
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Meter {
    reporter: Reporter,
    highwater: Arc<AtomicU64>,
}
impl Meter {
    pub(crate) fn new(reporter: Reporter) -> Self {
        Self {
            reporter,
            highwater: Arc::new(AtomicU64::new(0)),
        }
    }
    pub(crate) fn reporter(&self) -> Reporter {
        self.reporter.clone()
    }
    pub(crate) fn observe(&self, position: u64) {
        let previous = self.highwater.fetch_max(position, Ordering::AcqRel);
        if position > previous {
            self.reporter.add(position - previous);
        }
    }
}

impl Reporter {
    pub(crate) fn add(&self, bytes: u64) {
        if bytes == 0 || self.0.stopped.load(Ordering::Acquire) {
            return;
        }
        self.0.done.fetch_add(bytes, Ordering::AcqRel);
        self.0.wake();
    }
    pub(crate) fn set_total(&self, total: Option<u64>) {
        *self.0.total.lock().unwrap_or_else(|e| e.into_inner()) = total;
    }
}

pub(crate) struct ProgressGuard {
    reporter: Reporter,
}
impl ProgressGuard {
    pub(crate) fn optional(
        callback: Option<Callback>,
        total: Option<u64>,
    ) -> Result<Option<Self>, Error> {
        callback
            .map(|callback| Self::new(callback, total))
            .transpose()
    }
    pub(crate) fn new(callback: Callback, total: Option<u64>) -> Result<Self, Error> {
        let state = Arc::new(State {
            callback,
            done: AtomicU64::new(0),
            total: std::sync::Mutex::new(total),
            stopped: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            thread: OnceLock::new(),
            finished_notify: Notify::new(),
        });
        let owner = state.clone();
        std::thread::Builder::new()
            .name("b2-progress".into())
            .spawn(move || owner.run())
            .map_err(|_| Error::stream_io("starting progress callback failed"))?;
        Ok(Self {
            reporter: Reporter(state),
        })
    }
    pub(crate) fn reporter(&self) -> Reporter {
        self.reporter.clone()
    }
    pub(crate) async fn finish(&mut self) {
        self.reporter.0.stop();
        loop {
            let notified = self.reporter.0.finished_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.reporter.0.finished.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }
}
impl Drop for ProgressGuard {
    fn drop(&mut self) {
        self.reporter.0.stop();
    }
}

#[cfg(test)]
#[path = "progress_tests.rs"]
mod tests;
