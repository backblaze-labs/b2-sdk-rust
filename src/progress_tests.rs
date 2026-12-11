use super::{Callback, Meter, ProgressGuard};
use std::sync::{Arc, Mutex};

#[test]
fn no_callback_creates_no_progress_owner() {
    assert!(ProgressGuard::optional(None, None).unwrap().is_none());
}

#[tokio::test]
async fn meter_counts_only_increments_above_the_previous_highwater() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let callback = Callback::new(move |done, total| seen.lock().unwrap().push((done, total)));
    assert_eq!(format!("{callback:?}"), "ProgressCallback(..)");
    let mut guard = ProgressGuard::new(callback, Some(10)).unwrap();
    let reporter = guard.reporter();
    assert_eq!(format!("{reporter:?}"), "ProgressReporter(..)");
    let meter = Meter::new(reporter.clone());
    for position in [5, 5, 4, 10] {
        meter.observe(position);
    }
    guard.finish().await;
    reporter.add(1);
    assert_eq!(
        reporter.0.done.load(std::sync::atomic::Ordering::Acquire),
        10
    );
    let calls = calls.lock().unwrap();
    assert_eq!(calls.last(), Some(&(10, Some(10))));
    assert!(
        calls
            .iter()
            .all(|(done, total)| *done <= 10 && *total == Some(10))
    );
}

#[tokio::test]
async fn reporter_delivers_monotonic_terminal_update() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let output = seen.clone();
    let callback = Callback::new(move |done, total| output.lock().unwrap().push((done, total)));
    let mut guard = ProgressGuard::new(callback, Some(5)).unwrap();
    guard.reporter().add(2);
    guard.reporter().add(3);
    guard.finish().await;
    let calls = seen.lock().unwrap().clone();
    assert_eq!(calls.last(), Some(&(5, Some(5))));
    assert!(calls.windows(2).all(|values| values[0].0 <= values[1].0));
}

#[tokio::test]
async fn callback_consuming_wakeup_does_not_hide_new_progress() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let (first, first_call) = tokio::sync::oneshot::channel();
    let (second, second_call) = tokio::sync::oneshot::channel();
    let first = Mutex::new(Some(first));
    let second = Mutex::new(Some(second));
    let may_park = Arc::new(AtomicBool::new(false));
    let park = may_park.clone();
    let callback = Callback::new(move |done, total| {
        if done == 1
            && let Some(first) = first.lock().unwrap().take()
        {
            let _ = first.send(total);
            while !park.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            // Consume the notification sent while this callback was running.
            std::thread::park_timeout(Duration::from_secs(1));
        } else if done == 2
            && let Some(second) = second.lock().unwrap().take()
        {
            let _ = second.send(total);
        }
    });
    let mut guard = ProgressGuard::new(callback, Some(2)).unwrap();
    let reporter = guard.reporter();
    reporter.add(1);
    let first = tokio::time::timeout(Duration::from_secs(3), first_call).await;
    reporter.add(1);
    may_park.store(true, Ordering::Release);
    assert_eq!(first.unwrap().unwrap(), Some(2));

    // The caller does not stop the reporter until the second update arrives.
    let second = tokio::time::timeout(Duration::from_secs(3), second_call).await;
    guard.finish().await;
    assert_eq!(second.unwrap().unwrap(), Some(2));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn progress_worker_sleeps_after_delivering_pending_bytes() {
    use std::time::Duration;

    let (send, receive) = tokio::sync::oneshot::channel();
    let send = Mutex::new(Some(send));
    let callback = Callback::new(move |_, _| {
        if let Some(send) = send.lock().unwrap().take() {
            let thread = std::fs::read_link("/proc/thread-self").unwrap();
            let _ = send.send(std::path::Path::new("/proc").join(thread).join("stat"));
        }
    });
    let mut guard = ProgressGuard::new(callback, Some(2)).unwrap();
    guard.reporter().add(1);
    let stat = tokio::time::timeout(Duration::from_secs(3), receive)
        .await
        .expect("progress callback did not run")
        .unwrap();

    let parked = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let fields = std::fs::read_to_string(&stat).unwrap();
            let (_, state) = fields.rsplit_once(") ").unwrap();
            if state.starts_with("S ") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    guard.finish().await;
    parked.expect("progress worker spun instead of sleeping after it caught up");
}

#[tokio::test]
async fn terminal_count_includes_updates_before_stop() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let last = Arc::new(AtomicU64::new(0));
    let output = last.clone();
    let callback = Callback::new(move |done, _| {
        output.store(done, Ordering::Release);
    });
    let mut guard = ProgressGuard::new(callback, Some(1)).unwrap();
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
    let mut guard = ProgressGuard::new(callback, Some(5)).unwrap();
    let reporter = guard.reporter();
    reporter.add(5);
    guard.finish().await;
    let count = seen.lock().unwrap().len();
    reporter.add(7);
    assert_eq!(seen.lock().unwrap().len(), count);
    assert_eq!(seen.lock().unwrap().last(), Some(&(5, Some(5))));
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
    let mut guard = ProgressGuard::new(callback, Some(2)).unwrap();
    guard.reporter().add(1);
    guard.finish().await;
    assert_eq!(count.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn panicking_callback_does_not_escape_finish() {
    let callback = Callback::new(|_, _| panic!("synthetic callback panic"));
    let mut guard = ProgressGuard::new(callback, Some(1)).unwrap();
    guard.reporter().add(1);
    guard.finish().await;
}
