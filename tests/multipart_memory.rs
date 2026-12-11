#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]

use b2_sdk::transport::{
    BoxFuture, HttpTransport, RequestBody, ScriptedFailure, Simulator, TransportError,
};
use b2_sdk::{Client, ClientOptions, UploadBody, UploadOptions};
use bytes::Bytes;
use http::{Request, Response};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static TRACK: AtomicBool = AtomicBool::new(false);
static LARGE_ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

struct TrackedSystem;
unsafe impl GlobalAlloc for TrackedSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACK.load(Ordering::Relaxed) && layout.size() >= 4_000_000 {
            LARGE_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: TrackedSystem = TrackedSystem;

#[derive(Debug)]
struct StopTrackingAtTransport(Simulator);
impl HttpTransport for StopTrackingAtTransport {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        self.0.execute(request)
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        TRACK.store(false, Ordering::SeqCst);
        Box::pin(async move {
            let result = self.0.execute_upload(request).await;
            TRACK.store(
                result
                    .as_ref()
                    .is_ok_and(|response| !response.status().is_success()),
                Ordering::SeqCst,
            );
            result
        })
    }
}

#[derive(Clone)]
struct ChunkedSource;
impl UploadBody for ChunkedSource {
    fn len(&self) -> Option<u64> {
        Some(5_000_001)
    }
    fn replayable(&self) -> bool {
        true
    }
    fn reopen(&self) -> Option<Arc<dyn UploadBody>> {
        Some(Arc::new(self.clone()))
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        Box::pin(async {
            let stream = futures_util::stream::unfold(0usize, |offset| async move {
                if offset == 5_000_001 {
                    return None;
                }
                let count = (5_000_001 - offset).min(64 * 1024);
                Some((Ok(Bytes::from(vec![7; count])), offset + count))
            });
            Ok(Box::pin(stream) as RequestBody)
        })
    }
}

#[tokio::test(start_paused = true)]
async fn replayable_part_retry_allocates_no_part_sized_buffer() {
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_upload_part",
        1,
        503,
        "service_unavailable",
        "busy",
    )]);
    let bucket = sim.seed("memory-watermark");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .transport(Arc::new(StopTrackingAtTransport(sim.clone())))
            .api_base("http://b2sim.invalid")
            .danger_accept_any_host(),
    )
    .await
    .unwrap();
    LARGE_ALLOCATIONS.store(0, Ordering::SeqCst);
    TRACK.store(true, Ordering::SeqCst);
    client
        .files()
        .upload(
            &bucket,
            "memory",
            ChunkedSource,
            UploadOptions::default()
                .part_size(5_000_000)
                .concurrency(1)
                .resume(false),
        )
        .await
        .unwrap();
    TRACK.store(false, Ordering::SeqCst);
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&3));
    assert_eq!(
        LARGE_ALLOCATIONS.load(Ordering::SeqCst),
        0,
        "replayable part prehash must not allocate a part-sized buffer"
    );
}
