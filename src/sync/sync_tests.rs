use super::*;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[tokio::test]
async fn cancellation_stops_and_drains_blocking_hash() {
    use std::io::Read;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    struct GatedReader {
        started: Arc<tokio::sync::Notify>,
        release: std::sync::mpsc::Receiver<()>,
        reads: Arc<AtomicUsize>,
        dropped: Arc<AtomicBool>,
    }
    impl Read for GatedReader {
        fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.started.notify_one();
            self.release.recv().unwrap();
            output[0] = 1;
            Ok(1)
        }
    }
    impl Drop for GatedReader {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }
    let token = SyncCancellation::new();
    let started = Arc::new(tokio::sync::Notify::new());
    let reads = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicBool::new(false));
    let (release, receive) = std::sync::mpsc::channel();
    let worker = GatedReader {
        started: started.clone(),
        release: receive,
        reads: reads.clone(),
        dropped: dropped.clone(),
    };
    let for_task = token.clone();
    let job = tokio::spawn(async move {
        run_cancellable_blocking(&for_task, move |cancel| hash_reader(worker, 10, cancel)).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    token.cancel();
    tokio::task::yield_now().await;
    assert!(
        !job.is_finished(),
        "sync returned while blocking read was still in progress"
    );
    release.send(()).unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(5), job)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert_eq!(
        reads.load(Ordering::SeqCst),
        1,
        "hash continued reading after cancellation"
    );
    assert!(
        dropped.load(Ordering::SeqCst),
        "reader remained alive after return"
    );
}

#[cfg(all(
    feature = "simulator",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
#[tokio::test]
async fn sync_waits_for_active_hash_on_cancellation() {
    for (cancel, compare) in [
        (true, Comparator::Sha1),
        (false, Comparator::Sha1),
        (false, Comparator::Size),
    ] {
        assert_hash_in_flight_result(cancel, compare).await;
    }
}

#[cfg(all(
    feature = "simulator",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
async fn assert_hash_in_flight_result(cancel: bool, compare: Comparator) {
    use std::sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    let sim = crate::transport::Simulator::new();
    let bucket = sim.seed("sync-blocking-drain");
    let client = crate::Client::new(
        "id",
        "simulator-key",
        crate::ClientOptions::new()
            .transport(Arc::new(sim.clone()))
            .api_base("http://b2sim.invalid")
            .danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    let filename = std::path::PathBuf::from("sync-cancellation-hash-sentinel");
    std::fs::write(root.path().join(&filename), b"data").unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let finished = Arc::new(AtomicBool::new(false));
    *TEST_HASH_PAUSE.lock().unwrap() = Some(TestFsPause {
        relative: filename,
        started: started.clone(),
        release: release.clone(),
        finished: finished.clone(),
    });
    let cancellation = SyncCancellation::new();
    let options = SyncOptions::default()
        .compare(compare)
        .cancellation(cancellation.clone());
    let path = root.path().to_owned();
    let mut job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    let returned_early = if cancel {
        cancellation.cancel();
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut job)
            .await
            .is_ok()
    } else {
        // Keep the length unchanged so a size check alone cannot detect this write.
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(root.path().join("sync-cancellation-hash-sentinel"))
            .unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86_400))
            .unwrap();
        false
    };
    let (lock, signal) = &*release;
    *lock.lock().unwrap() = true;
    signal.notify_all();
    assert!(
        !returned_early,
        "sync returned before its blocking hash exited"
    );
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    if cancel {
        assert_eq!(error.kind(), crate::ErrorKind::Cancelled);
    } else {
        assert_eq!(error.kind(), crate::ErrorKind::PartialFailure);
        let [failure] = error.result().failed() else {
            panic!("expected one failed source")
        };
        assert_eq!(failure.error().kind(), crate::ErrorKind::StreamIo);
        assert_eq!(
            failure.path(),
            std::path::Path::new("sync-cancellation-hash-sentinel")
        );
        let cause = std::error::Error::source(failure.error()).unwrap();
        assert_eq!(cause.to_string(), "sync source changed while hashing");
    }
    assert!(finished.load(Ordering::SeqCst));
    assert_eq!(sim.calls().get("b2_upload_file"), None);
    *TEST_HASH_PAUSE.lock().unwrap() = None;
}

#[cfg(all(
    feature = "simulator",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
#[tokio::test]
async fn sync_waits_for_active_walk_on_cancellation() {
    let _serial = TEST_WALK_TEST_LOCK.lock().await;
    use std::sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    let sim = crate::transport::Simulator::new();
    let bucket = sim.seed("sync-walk-drain");
    let client = crate::Client::new(
        "id",
        "simulator-key",
        crate::ClientOptions::new()
            .transport(Arc::new(sim.clone()))
            .api_base("http://b2sim.invalid")
            .danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    let filename = std::path::PathBuf::from("sync-cancellation-walk-sentinel");
    std::fs::write(root.path().join(&filename), b"data").unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let finished = Arc::new(AtomicBool::new(false));
    *TEST_WALK_PAUSE.lock().unwrap() = Some(TestFsPause {
        relative: filename,
        started: started.clone(),
        release: release.clone(),
        finished: finished.clone(),
    });
    let cancellation = SyncCancellation::new();
    let options = SyncOptions::default().cancellation(cancellation.clone());
    let path = root.path().to_owned();
    let mut job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    cancellation.cancel();
    let returned_early = tokio::time::timeout(std::time::Duration::from_millis(100), &mut job)
        .await
        .is_ok();
    let (lock, signal) = &*release;
    *lock.lock().unwrap() = true;
    signal.notify_all();
    assert!(
        !returned_early,
        "sync returned before its blocking walk exited"
    );
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Cancelled);
    assert!(finished.load(Ordering::SeqCst));
    assert_eq!(sim.calls().get("b2_upload_file"), None);
    *TEST_WALK_PAUSE.lock().unwrap() = None;
}

#[cfg(all(
    feature = "simulator",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
#[tokio::test]
async fn active_walk_stops_cooperatively_after_cancellation() {
    assert_walk_interruption(true).await;
    #[cfg(unix)]
    assert_walk_interruption(false).await;
}

#[cfg(all(
    feature = "simulator",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
async fn assert_walk_interruption(cancel: bool) {
    use std::sync::{Arc, Condvar, Mutex, atomic::AtomicBool};
    let _serial = TEST_WALK_TEST_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let relative = std::path::PathBuf::from("direct-walk-cancel-sentinel");
    let entry = root.path().join(&relative);
    if cancel {
        std::fs::write(&entry, b"data").unwrap();
    } else {
        std::fs::create_dir(&entry).unwrap();
    }
    let anchor =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    *TEST_WALK_PAUSE.lock().unwrap() = Some(TestFsPause {
        relative: relative.clone(),
        started: started.clone(),
        release: release.clone(),
        finished: Arc::new(AtomicBool::new(false)),
    });
    let token = SyncCancellation::new();
    let worker_token = token.clone();
    let job = tokio::task::spawn_blocking(move || walk_files(&anchor, &worker_token));
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    if cancel {
        token.cancel();
    } else {
        std::fs::remove_dir(&entry).unwrap();
    }
    let (lock, condition) = &*release;
    *lock.lock().unwrap() = true;
    condition.notify_all();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), job)
        .await
        .unwrap()
        .unwrap();
    *TEST_WALK_PAUSE.lock().unwrap() = None;
    if cancel {
        assert_eq!(
            result.err().unwrap().kind(),
            std::io::ErrorKind::Interrupted
        );
    } else {
        let entries = result.unwrap();
        let [missing] = entries.as_slice() else {
            panic!("expected the missing subtree")
        };
        assert_eq!(missing.relative, relative);
        assert_eq!(
            missing.snapshot.as_ref().unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn cancelled_walk_stops_before_enumerating() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), b"data").unwrap();
    let anchor =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let token = SyncCancellation::new();
    token.cancel();
    assert_eq!(
        walk_files(&anchor, &token).err().unwrap().kind(),
        std::io::ErrorKind::Interrupted
    );
}

#[test]
fn remote_names_join_components_and_enforce_byte_limit() {
    use std::path::Path;
    assert_eq!(
        remote_name("prefix", Path::new("dir/file.txt")).unwrap(),
        "prefix/dir/file.txt"
    );
    assert_eq!(
        remote_name("prefix/", Path::new("file.txt")).unwrap(),
        "prefix/file.txt"
    );
    assert!(remote_name("", Path::new(&"é".repeat(513))).is_err());
    assert!(remote_name("", Path::new("../escape")).is_err());
}

#[cfg(unix)]
#[test]
fn unix_literal_backslash_is_not_a_separator() {
    let value = remote_name("", std::path::Path::new(r"dir\file")).unwrap();
    assert_eq!(value, r"dir\file");
}

#[cfg(windows)]
#[test]
fn windows_components_map_to_forward_slashes() {
    let value = remote_name("", std::path::Path::new(r"dir\file")).unwrap();
    assert_eq!(value, "dir/file");
}

#[test]
fn compare_modes_table_test() {
    use crate::types::{ContentSha1, Sha1Digest, file::FileVersion};
    let mut remote: FileVersion =
        serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
    let sha = Sha1Digest::from_hex("a9993e364706816aba3e25717850c26c9cd0d89d").unwrap();
    let millis = 1_761_955_200_000;
    assert!(remote_matches(Comparator::None, 9, 7, None, &remote).unwrap());
    assert!(remote_matches(Comparator::Size, 3, 7, None, &remote).unwrap());
    assert!(!remote_matches(Comparator::Size, 4, 7, None, &remote).unwrap());
    assert!(remote_matches(Comparator::ModTime, 3, millis, None, &remote).unwrap());
    assert!(!remote_matches(Comparator::ModTime, 3, millis + 1, None, &remote).unwrap());
    remote
        .file_info
        .insert("src_last_modified_millis".into(), "bad".into());
    assert!(remote_matches(Comparator::ModTime, 3, millis, None, &remote).is_err());
    remote.file_info.remove("src_last_modified_millis");
    assert!(!remote_matches(Comparator::ModTime, 3, millis, None, &remote).unwrap());
    assert!(remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
    remote.content_sha1 = ContentSha1::None;
    assert!(!remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
    remote
        .file_info
        .insert("large_file_sha1".into(), sha.to_string());
    assert!(remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
    remote.content_sha1 = ContentSha1::HexDigitsAtEnd;
    assert!(!remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
    assert!(
        !remote_matches(
            Comparator::Sha1,
            3,
            millis,
            Some(Sha1Digest([0; 20])),
            &remote
        )
        .unwrap()
    );
}

#[test]
fn sha1_comparison_does_not_skip_matching_unverified_digest() {
    use crate::types::{Sha1Digest, file::FileVersion};

    let mut response: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
    // The listing for remote "xyz" claims the SHA-1 of local "abc".
    response["contentLength"] = serde_json::json!(3);
    response["contentSha1"] =
        serde_json::json!("unverified:a9993e364706816aba3e25717850c26c9cd0d89d");
    let remote: FileVersion = serde_json::from_value(response).unwrap();
    let local = Sha1Digest::from_hex("a9993e364706816aba3e25717850c26c9cd0d89d").unwrap();

    assert!(!remote_matches(Comparator::Sha1, 3, 0, Some(local), &remote).unwrap());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn wide_walk_succeeds_with_low_fd_limit() {
    const CHILD: &str = "B2_SDK_TEST_WIDE_WALK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new("sh")
            .args(["-c", r#"ulimit -n 64 && exec "$1" --exact "$2""#, "sh"])
            .arg(std::env::current_exe().unwrap())
            .arg("sync::tests::wide_walk_succeeds_with_low_fd_limit")
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }

    let root = tempfile::tempdir().unwrap();
    for n in 0..100 {
        let child = root.path().join(format!("dir-{n:03}"));
        std::fs::create_dir(&child).unwrap();
        std::fs::write(child.join("file"), b"ok").unwrap();
    }
    let anchor =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let items = walk_files(&anchor, &SyncCancellation::new()).unwrap();
    let files = items.iter().filter(|item| item.snapshot.is_ok()).count();
    assert_eq!(files, 100, "{} paths failed", items.len() - files);
    assert_eq!(items.len(), 100);
}

#[cfg(unix)]
#[test]
fn dry_run_source_check_rejects_a_replacement() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), b"abc").unwrap();
    let anchor =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let relative = std::path::Path::new("file");
    let snapshot = snapshot_file(&safe_open_anchored(&anchor, relative).unwrap()).unwrap();
    assert!(dry_run_source_check(&anchor, relative, &snapshot).is_ok());
    std::fs::write(root.path().join("other"), b"xyz").unwrap();
    std::fs::rename(root.path().join("other"), root.path().join("file")).unwrap();
    assert!(dry_run_source_check(&anchor, relative, &snapshot).is_err());
}

#[cfg(unix)]
#[test]
fn skip_checks_source_identity_after_the_walk() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), b"abc").unwrap();
    let anchor =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let relative = std::path::Path::new("file");
    let snapshot = snapshot_file(&safe_open_anchored(&anchor, relative).unwrap()).unwrap();
    let remote: crate::types::file::FileVersion =
        serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
    assert!(
        remote_matches_checked(
            Comparator::Size,
            0,
            None,
            &remote,
            &anchor,
            relative,
            &snapshot
        )
        .unwrap()
    );
    std::fs::write(root.path().join("other"), b"xyz").unwrap();
    std::fs::rename(root.path().join("other"), root.path().join("file")).unwrap();
    assert!(
        remote_matches_checked(
            Comparator::Size,
            0,
            None,
            &remote,
            &anchor,
            relative,
            &snapshot
        )
        .is_err()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn upload_stream_rejects_path_replacement_after_open() {
    use crate::files::upload::UploadBody;
    use futures_util::StreamExt;
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), b"first").unwrap();
    let anchor = std::sync::Arc::new(
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap(),
    );
    let relative = std::path::PathBuf::from("file");
    let file = safe_open_anchored(&anchor, &relative).unwrap();
    let snapshot = snapshot_file(&file).unwrap();
    let digest = hash_opened(&anchor, &relative, &snapshot, &SyncCancellation::new()).unwrap();
    let body = SyncBody {
        root: anchor,
        relative,
        snapshot,
        digest,
    };
    let mut stream = body.open().await.unwrap();
    std::fs::write(root.path().join("new"), b"other").unwrap();
    std::fs::rename(root.path().join("new"), root.path().join("file")).unwrap();
    let mut saw_error = false;
    while let Some(chunk) = stream.next().await {
        if chunk.is_err() {
            saw_error = true;
        }
    }
    assert!(saw_error, "a replaced path must fail the upload stream");
}

#[cfg(unix)]
#[tokio::test]
async fn reopened_upload_rejects_stale_snapshot_growth_and_deleted_path() {
    use crate::files::upload::UploadBody;
    use futures_util::StreamExt;
    use std::io::Write;

    for change in ["before reopen", "grow", "delete"] {
        let root = tempfile::tempdir().unwrap();
        let relative = std::path::PathBuf::from("source");
        let path = root.path().join(&relative);
        std::fs::write(&path, b"abc").unwrap();
        let anchor = std::sync::Arc::new(
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap(),
        );
        let snapshot = snapshot_file(&safe_open_anchored(&anchor, &relative).unwrap()).unwrap();
        let digest = hash_opened(&anchor, &relative, &snapshot, &SyncCancellation::new()).unwrap();
        let body = SyncBody {
            root: anchor,
            relative,
            snapshot,
            digest,
        };
        if change == "before reopen" {
            std::fs::write(&path, b"a longer body").unwrap();
            let error = body.open().await.err().expect("stale snapshot must fail");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), "sync source changed after walk");
            continue;
        }
        let mut stream = body.open().await.unwrap();
        if change == "grow" {
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(b"d")
                .unwrap();
            let error = stream.next().await.unwrap().unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), "sync source grew during upload");
        } else {
            assert_eq!(stream.next().await.unwrap().unwrap(), &b"abc"[..]);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(
                stream.next().await.unwrap().unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
        }
        assert!(stream.next().await.is_none());
    }
}

#[cfg(unix)]
#[test]
fn sync_rejects_non_utf8_names_and_paths_without_a_file_component() {
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;
    let local = Path::new(std::ffi::OsStr::from_bytes(b"invalid-\xff"));
    assert!(
        remote_name("prefix", local)
            .unwrap_err()
            .to_string()
            .contains("not UTF-8")
    );
    assert!(
        remote_name("prefix", Path::new(""))
            .unwrap_err()
            .to_string()
            .contains("empty relative sync path")
    );

    let root = tempfile::tempdir().unwrap();
    let anchor =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    assert_eq!(
        safe_open_anchored(&anchor, Path::new(""))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert_eq!(
        open_dir_anchored(&anchor, Path::new(".."))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert_eq!(
        snapshot_file(&std::fs::File::open(root.path()).unwrap())
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidInput
    );
}

#[cfg(unix)]
#[test]
fn hashing_rejects_a_replaced_file_before_upload() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), b"abc").unwrap();
    let anchor =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let first = safe_open_anchored(&anchor, std::path::Path::new("file")).unwrap();
    let snapshot = snapshot_file(&first).unwrap();
    assert_eq!(
        hash_opened(
            &anchor,
            std::path::Path::new("file"),
            &snapshot,
            &SyncCancellation::new()
        )
        .unwrap()
        .to_string(),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    std::fs::write(root.path().join("replacement"), b"xyz").unwrap();
    std::fs::rename(root.path().join("replacement"), root.path().join("file")).unwrap();
    assert!(
        hash_opened(
            &anchor,
            std::path::Path::new("file"),
            &snapshot,
            &SyncCancellation::new()
        )
        .is_err()
    );
}

#[cfg(unix)]
#[test]
fn walk_skips_inner_symlinks_and_keeps_regular_paths() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("nested")).unwrap();
    std::fs::write(root.path().join("nested/file"), b"ok").unwrap();
    std::fs::write(root.path().join("top"), b"ok").unwrap();
    std::fs::write(outside.path().join("secret"), b"no").unwrap();
    symlink(outside.path(), root.path().join("outside")).unwrap();
    symlink(root.path().join("top"), root.path().join("link")).unwrap();
    let anchor =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let items = walk_files(&anchor, &SyncCancellation::new()).unwrap();
    let names: Vec<_> = items
        .into_iter()
        .map(|item| {
            assert!(item.snapshot.is_ok());
            item.relative
        })
        .collect();
    assert_eq!(
        names,
        vec![
            std::path::PathBuf::from("nested/file"),
            std::path::PathBuf::from("top")
        ]
    );
}

#[cfg(unix)]
#[test]
fn sync_detects_replacement_even_when_size_matches() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), b"first").unwrap();
    let anchor =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let first = safe_open_anchored(&anchor, std::path::Path::new("file")).unwrap();
    let snapshot = snapshot_file(&first).unwrap();
    std::fs::write(root.path().join("replacement"), b"other").unwrap();
    std::fs::rename(root.path().join("replacement"), root.path().join("file")).unwrap();
    let second = safe_open_anchored(&anchor, std::path::Path::new("file")).unwrap();
    assert!(!snapshot.matches(&second).unwrap());
}

#[cfg(unix)]
#[test]
fn sync_reopen_stays_anchored_when_root_path_is_replaced() {
    use std::io::Read;
    use std::os::unix::fs::symlink;
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("root");
    let moved = parent.path().join("moved");
    let outside = parent.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(root.join("file"), b"inside").unwrap();
    std::fs::write(outside.join("file"), b"outside").unwrap();
    let anchor = cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority()).unwrap();
    std::fs::rename(&root, moved).unwrap();
    symlink(outside, &root).unwrap();
    let mut file = safe_open_anchored(&anchor, std::path::Path::new("file")).unwrap();
    let mut value = String::new();
    file.read_to_string(&mut value).unwrap();
    assert_eq!(value, "inside");
}

#[test]
fn hashing_rejects_sources_that_grew_or_shrank() {
    let cancellation = SyncCancellation::new();
    for (length, message) in [
        (2, "sync source grew"),
        (4, "sync source changed while hashing"),
    ] {
        let error = hash_reader(&b"abc"[..], length, &cancellation).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), message);
    }
}

#[cfg(unix)]
#[test]
fn reopened_files_reject_symlinks_in_every_component_and_fifos() {
    use std::os::unix::fs::symlink;
    use std::path::Path;
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("safe")).unwrap();
    std::fs::write(root.path().join("safe/file"), b"inside").unwrap();
    std::fs::write(outside.path().join("file"), b"outside").unwrap();
    let anchor =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    assert!(safe_open_anchored(&anchor, Path::new("safe/file")).is_ok());
    symlink(outside.path().join("file"), root.path().join("leaf-link")).unwrap();
    symlink(outside.path(), root.path().join("dir-link")).unwrap();
    assert!(safe_open_anchored(&anchor, Path::new("leaf-link")).is_err());
    assert!(safe_open_anchored(&anchor, Path::new("dir-link/file")).is_err());
    assert!(
        std::process::Command::new("mkfifo")
            .arg(root.path().join("pipe"))
            .status()
            .unwrap()
            .success()
    );
    assert!(safe_open_anchored(&anchor, Path::new("pipe")).is_err());
}

#[tokio::test]
async fn cancellation_handle_wakes_waiters_and_retains_state() {
    let token = SyncCancellation::new();
    let clone = token.clone();
    assert!(!token.is_cancelled());
    let waiter = tokio::spawn(async move { clone.cancelled().await });
    token.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
        .await
        .unwrap()
        .unwrap();
    assert!(token.is_cancelled());
    tokio::time::timeout(std::time::Duration::from_secs(2), token.cancelled())
        .await
        .unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn supported_platform_guard_accepts_current_target() {
    assert!(platform_guard().is_ok());
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
#[test]
fn unsupported_platform_guard_reports_target() {
    let error = platform_guard().unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Unsupported);
    assert!(error.to_string().contains(std::env::consts::OS));
    assert!(error.to_string().contains(std::env::consts::ARCH));
}

#[test]
fn options_reject_zero_and_conflicting_values() {
    assert_eq!(
        SyncOptions::default().validate().unwrap(),
        (Comparator::ModTime, 4)
    );
    assert!(SyncOptions::default().concurrency(0).validate().is_err());
    assert!(
        SyncOptions::default()
            .concurrency(2)
            .concurrency(3)
            .validate()
            .is_err()
    );
    assert!(
        SyncOptions::default()
            .compare(Comparator::Size)
            .compare(Comparator::Sha1)
            .validate()
            .is_err()
    );
    assert!(
        SyncOptions::default()
            .concurrency(2)
            .concurrency(2)
            .compare(Comparator::Size)
            .compare(Comparator::Size)
            .validate()
            .is_ok()
    );
}
