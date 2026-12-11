use super::{TrackedUploadBody, UploadBody};
use bytes::Bytes;
use futures_util::TryStreamExt;
use std::sync::{Arc, atomic::AtomicBool};

#[tokio::test]
async fn tracked_body_preserves_reopen_capability() {
    let body = Bytes::from_static(b"replay me");
    let tracked = TrackedUploadBody {
        body: &body,
        opened: Arc::new(AtomicBool::new(false)),
    };
    let reopened = tracked.reopen().expect("tracked body must be reopenable");
    let bytes = reopened
        .open()
        .await
        .unwrap()
        .try_fold(Vec::new(), |mut out, chunk| async move {
            out.extend_from_slice(&chunk);
            Ok(out)
        })
        .await
        .unwrap();
    assert_eq!(bytes, b"replay me");
}
