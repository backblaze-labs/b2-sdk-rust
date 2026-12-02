//! Serialized progress delivery for one transfer.
use crate::Error;
use std::fmt;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
};
use tokio::sync::Notify;

#[derive(Clone)]
pub(crate) struct Callback(Arc<dyn Fn(u64, i64) + Send + Sync + 'static>);
impl Callback {
    pub(crate) fn new(callback: impl Fn(u64, i64) + Send + Sync + 'static) -> Self {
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
    total: AtomicI64,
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
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (self.callback.0)(done, self.total.load(Ordering::Acquire));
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
    pub(crate) fn set_total(&self, total: i64) {
        self.0.total.store(total, Ordering::Release);
    }
}

pub(crate) struct ProgressGuard {
    reporter: Reporter,
}
impl ProgressGuard {
    pub(crate) fn optional(callback: Option<Callback>, total: i64) -> Result<Option<Self>, Error> {
        callback
            .map(|callback| Self::new(callback, total))
            .transpose()
    }
    pub(crate) fn new(callback: Callback, total: i64) -> Result<Self, Error> {
        let state = Arc::new(State {
            callback,
            done: AtomicU64::new(0),
            total: AtomicI64::new(total),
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
mod tests {
    use super::{Callback, ProgressGuard};
    use std::sync::{Arc, Mutex};

    #[test]
    fn no_callback_creates_no_progress_owner() {
        assert!(ProgressGuard::optional(None, -1).unwrap().is_none());
    }

    #[tokio::test]
    async fn reporter_delivers_monotonic_terminal_update() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let output = seen.clone();
        let callback = Callback::new(move |done, total| output.lock().unwrap().push((done, total)));
        let mut guard = ProgressGuard::new(callback, 5).unwrap();
        guard.reporter().add(2);
        guard.reporter().add(3);
        guard.finish().await;
        let calls = seen.lock().unwrap().clone();
        assert_eq!(calls.last(), Some(&(5, 5)));
        assert!(calls.windows(2).all(|values| values[0].0 <= values[1].0));
    }

    #[tokio::test]
    async fn terminal_count_includes_updates_before_stop() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let last = Arc::new(AtomicU64::new(0));
        let output = last.clone();
        let callback = Callback::new(move |done, _| {
            output.store(done, Ordering::Release);
        });
        let mut guard = ProgressGuard::new(callback, 1).unwrap();
        // Let the owner start before racing an update with completion.
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        guard.reporter().add(1);
        guard.finish().await;
        assert_eq!(last.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn no_callback_after_terminal() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let output = seen.clone();
        let callback = Callback::new(move |done, total| output.lock().unwrap().push((done, total)));
        let mut guard = ProgressGuard::new(callback, 5).unwrap();
        let reporter = guard.reporter();
        reporter.add(5);
        guard.finish().await;
        let count = seen.lock().unwrap().len();
        reporter.add(7);
        assert_eq!(seen.lock().unwrap().len(), count);
        assert_eq!(seen.lock().unwrap().last(), Some(&(5, 5)));
    }

    #[tokio::test]
    async fn panic_disables_all_later_callbacks() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let count = Arc::new(AtomicUsize::new(0));
        let observed = count.clone();
        let callback = Callback::new(move |_, _| {
            observed.fetch_add(1, Ordering::AcqRel);
            panic!("synthetic panic");
        });
        let mut guard = ProgressGuard::new(callback, 2).unwrap();
        guard.reporter().add(1);
        guard.finish().await;
        assert_eq!(count.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn panicking_callback_does_not_escape_finish() {
        let callback = Callback::new(|_, _| panic!("synthetic callback panic"));
        let mut guard = ProgressGuard::new(callback, 1).unwrap();
        guard.reporter().add(1);
        guard.finish().await;
    }
}
