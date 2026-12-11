#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]

use b2_sdk::files::upload::ReplayableSource;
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
static TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
tokio::task_local! { static IN_TRANSPORT: bool; }
static LARGE_ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static LIVE_PART_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_PART_BYTES: AtomicUsize = AtomicUsize::new(0);
static TRACKED_PTRS: [AtomicUsize; 256] = [const { AtomicUsize::new(0) }; 256];
static TRACKED_SIZES: [AtomicUsize; 256] = [const { AtomicUsize::new(0) }; 256];

fn track_large(pointer: *mut u8, size: usize) {
    if pointer.is_null()
        || !TRACK.load(Ordering::Relaxed)
        || size < 4_000_000
        || IN_TRANSPORT.try_with(|inside| *inside).unwrap_or(false)
    {
        return;
    }
    LARGE_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    for (slot, bytes) in TRACKED_PTRS.iter().zip(TRACKED_SIZES.iter()) {
        if slot
            .compare_exchange(0, pointer as usize, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            bytes.store(size, Ordering::Release);
            let live = LIVE_PART_BYTES.fetch_add(size, Ordering::SeqCst) + size;
            PEAK_PART_BYTES.fetch_max(live, Ordering::SeqCst);
            return;
        }
    }
    panic!("large allocation tracker exhausted");
}

fn untrack_large(pointer: *mut u8) {
    for (slot, bytes) in TRACKED_PTRS.iter().zip(TRACKED_SIZES.iter()) {
        if slot.load(Ordering::Acquire) == pointer as usize {
            let size = bytes.swap(0, Ordering::AcqRel);
            LIVE_PART_BYTES.fetch_sub(size, Ordering::SeqCst);
            slot.store(0, Ordering::Release);
            return;
        }
    }
}

struct TrackedSystem;
unsafe impl GlobalAlloc for TrackedSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        track_large(pointer, layout.size());
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        if layout.size() >= 4_000_000 {
            untrack_large(pointer);
        }
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if layout.size() >= 4_000_000 {
            untrack_large(pointer);
        }
        let new_pointer = unsafe { System.realloc(pointer, layout, new_size) };
        track_large(new_pointer, new_size);
        new_pointer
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
        let auth = request.uri().path().ends_with("b2_authorize_account");
        Box::pin(async move {
            let response = IN_TRANSPORT
                .scope(true, async { self.0.execute(request).await })
                .await?;
            if !auth {
                return Ok(response);
            }
            let (parts, bytes) = response.into_parts();
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            value["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(5_000_000);
            Ok(Response::from_parts(parts, Bytes::from(value.to_string())))
        })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(IN_TRANSPORT.scope(true, async { self.0.execute_upload(request).await }))
    }
}

#[tokio::test(start_paused = true)]
async fn four_file_sync_sixteen_part_aggregate_peak_has_no_part_buffers() {
    let _guard = TEST_LOCK.lock().await;
    let sim = Simulator::new();
    let bucket = sim.seed("aggregate-memory");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(StopTrackingAtTransport(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    for n in 0..4 {
        std::fs::File::create(root.path().join(format!("file-{n}")))
            .unwrap()
            .set_len(15_000_001)
            .unwrap();
    }
    LIVE_PART_BYTES.store(0, Ordering::SeqCst);
    PEAK_PART_BYTES.store(0, Ordering::SeqCst);
    LARGE_ALLOCATIONS.store(0, Ordering::SeqCst);
    TRACK.store(true, Ordering::SeqCst);
    let result = b2_sdk::sync::sync(
        &client,
        &bucket,
        "",
        root.path(),
        b2_sdk::sync::SyncOptions::default(),
    )
    .await
    .unwrap();
    TRACK.store(false, Ordering::SeqCst);
    assert_eq!(result.uploaded().len(), 4);
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&16));
    assert!(
        PEAK_PART_BYTES.load(Ordering::SeqCst) < 4_000_000,
        "replayable sync allocated part-sized buffers: peak={} bytes",
        PEAK_PART_BYTES.load(Ordering::SeqCst)
    );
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
    fn range_source(&self) -> Option<Arc<dyn ReplayableSource>> {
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
impl ReplayableSource for ChunkedSource {
    fn open_range(
        &self,
        _offset: u64,
        length: u64,
    ) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        Box::pin(async move {
            let stream = futures_util::stream::unfold(length, |left| async move {
                if left == 0 {
                    return None;
                }
                let count = left.min(64 * 1024) as usize;
                Some((Ok(Bytes::from(vec![7; count])), left - count as u64))
            });
            Ok(Box::pin(stream) as RequestBody)
        })
    }
}

struct SinglePassChunked;
impl UploadBody for SinglePassChunked {
    fn len(&self) -> Option<u64> {
        Some(5_000_001)
    }
    fn replayable(&self) -> bool {
        false
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        ChunkedSource.open()
    }
}
struct UnknownChunked;
impl UploadBody for UnknownChunked {
    fn len(&self) -> Option<u64> {
        None
    }
    fn replayable(&self) -> bool {
        false
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        ChunkedSource.open()
    }
}

#[tokio::test(start_paused = true)]
async fn unknown_single_pass_part_buffer_stays_at_part_size() {
    let _guard = TEST_LOCK.lock().await;
    let sim = Simulator::new();
    let bucket = sim.seed("unknown-buffer-peak");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(StopTrackingAtTransport(sim)))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    LIVE_PART_BYTES.store(0, Ordering::SeqCst);
    PEAK_PART_BYTES.store(0, Ordering::SeqCst);
    TRACK.store(true, Ordering::SeqCst);
    client
        .files()
        .upload(
            &bucket,
            "unknown",
            UnknownChunked,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(4)
                .with_resume(false),
        )
        .await
        .unwrap();
    TRACK.store(false, Ordering::SeqCst);
    assert!(
        PEAK_PART_BYTES.load(Ordering::SeqCst) <= 5_000_000,
        "unknown single-pass part buffer exceeded part size: {}",
        PEAK_PART_BYTES.load(Ordering::SeqCst)
    );
}

#[tokio::test(start_paused = true)]
async fn single_pass_part_buffer_stays_at_part_size() {
    let _guard = TEST_LOCK.lock().await;
    let sim = Simulator::new();
    let bucket = sim.seed("single-buffer-peak");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(StopTrackingAtTransport(sim)))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    LIVE_PART_BYTES.store(0, Ordering::SeqCst);
    PEAK_PART_BYTES.store(0, Ordering::SeqCst);
    TRACK.store(true, Ordering::SeqCst);
    client
        .files()
        .upload(
            &bucket,
            "single",
            SinglePassChunked,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(4)
                .with_resume(false),
        )
        .await
        .unwrap();
    TRACK.store(false, Ordering::SeqCst);
    assert!(
        PEAK_PART_BYTES.load(Ordering::SeqCst) <= 5_000_000,
        "single-pass part buffer exceeded part size: {}",
        PEAK_PART_BYTES.load(Ordering::SeqCst)
    );
}

#[tokio::test(start_paused = true)]
async fn replayable_part_retry_allocates_no_part_sized_buffer() {
    let _guard = TEST_LOCK.lock().await;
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
            .with_transport(Arc::new(StopTrackingAtTransport(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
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
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(false),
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
