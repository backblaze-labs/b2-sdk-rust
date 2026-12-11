use super::{LARGE_FILE_LIMIT_BYTES, checked_part_size, validate_large_layout};
#[cfg(feature = "simulator")]
#[tokio::test]
async fn cancelled_before_multipart_start_sends_no_write() {
    use std::sync::Arc;
    let sim = crate::transport::Simulator::new();
    let bucket = sim.seed("cancel-before-multipart-start");
    let client = crate::Client::new(
        "id",
        "simulator-key",
        crate::ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let (_, signal) = tokio::sync::watch::channel(true);
    let body = bytes::Bytes::from(vec![1; 5_000_001]);
    let options = crate::UploadOptions::default()
        .with_part_size(5_000_000)
        .cancel_signal(signal);
    let error = client
        .files()
        .upload_large(&bucket, "file", &body, options, body.len() as u64)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Cancelled);
    assert_eq!(sim.calls().get("b2_start_large_file"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}
#[cfg(feature = "simulator")]
#[tokio::test]
async fn resume_disabled_cancel_signal_cleanup_failure_reports_orphan_id() {
    use crate::transport::{BoxFuture, HttpTransport, RequestBody, Simulator, TransportError};
    use bytes::Bytes;
    use http::{Request, Response};
    use std::sync::Arc;
    #[derive(Debug)]
    struct CancelAfterStart {
        sim: Simulator,
        signal: tokio::sync::watch::Sender<bool>,
    }
    impl HttpTransport for CancelAfterStart {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let start = request.uri().path().ends_with("b2_start_large_file");
            let response = self.sim.execute(request);
            let signal = self.signal.clone();
            Box::pin(async move {
                let response = response.await?;
                if start {
                    signal.send_replace(true);
                }
                Ok(response)
            })
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.sim.execute_upload(request)
        }
    }
    let sim = Simulator::new().with_failures(vec![crate::transport::ScriptedFailure::new(
        "b2_cancel_large_file",
        1,
        400,
        "bad_request",
        "cancel failed",
    )]);
    let bucket = sim.seed("disabled-cancel-signal");
    let (signal, receiver) = tokio::sync::watch::channel(false);
    let client = crate::Client::new(
        "id",
        "simulator-key",
        crate::ClientOptions::new()
            .with_transport(Arc::new(CancelAfterStart {
                sim: sim.clone(),
                signal,
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let body = Bytes::from(vec![1; 5_000_001]);
    let options = crate::UploadOptions::default()
        .with_part_size(5_000_000)
        .cancel_signal(receiver);
    let error = client
        .files()
        .upload_large(&bucket, "target", &body, options, body.len() as u64)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Cancelled);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    let response = client
        .send_api(
            "b2_list_unfinished_large_files",
            Bytes::from(serde_json::json!({"bucketId":bucket}).to_string()),
        )
        .await
        .unwrap();
    let page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let id = page["files"][0]["fileId"]
        .as_str()
        .expect("orphan remains visible");
    assert!(error.to_string().contains("cleanup failed"), "{error}");
    assert!(
        error.to_string().contains(id),
        "error must identify orphan {id}: {error}"
    );
}
#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_stream_limit_cancels_without_uploading_extra_part() {
    use bytes::Bytes;
    use std::sync::Arc;
    let sim = crate::transport::Simulator::new();
    let bucket = sim.seed("mock-sized-part-limit");
    let client = crate::Client::new(
        "id",
        "simulator-key",
        crate::ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let source = crate::UploadStream::new(futures_util::stream::once(async {
        Ok(Bytes::from(vec![1; 10_000_001]))
    }));
    let error = client
        .files()
        .upload_unknown_with_limit(
            &bucket,
            "limited",
            &source,
            crate::UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1),
            2,
            LARGE_FILE_LIMIT_BYTES,
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&2));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}
#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_multipart_enforces_inclusive_byte_limit() {
    use bytes::Bytes;
    use std::sync::Arc;

    let sim = crate::transport::Simulator::new();
    let bucket = sim.seed("stream-byte-limit");
    let client = crate::Client::new(
        "id",
        "simulator-key",
        crate::ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let max_bytes = 5_000_001;
    let upload = |length| {
        let client = client.files();
        let bucket = &bucket;
        async move {
            let source = crate::UploadStream::new(futures_util::stream::once(async move {
                Ok(Bytes::from(vec![1; length]))
            }));
            client
                .upload_unknown_with_limit(
                    bucket,
                    "limited",
                    &source,
                    crate::UploadOptions::default().with_part_size(5_000_000),
                    10_000,
                    max_bytes,
                )
                .await
        }
    };
    let result = upload(max_bytes as usize).await.unwrap();
    assert_eq!(result.version().content_length, max_bytes);
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);

    let error = upload(max_bytes as usize + 1).await.unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
    assert!(error.to_string().contains("unknown stream exceeds 10 TB"));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[tokio::test]
async fn multipart_hash_enforces_inclusive_byte_limit() {
    let exact = bytes::Bytes::from_static(b"abc");
    let digest = super::hash_source(&exact, None, 3).await.unwrap();
    assert_eq!(
        digest.to_string(),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );

    let over_limit = bytes::Bytes::from_static(b"abcd");
    let error = super::hash_source(&over_limit, None, 3).await.unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
    assert!(
        error
            .to_string()
            .contains("upload exceeds the 10 TB size limit")
    );
}

#[tokio::test]
async fn cancelled_part_task_is_reported_as_a_multipart_io_failure() {
    let task = tokio::spawn(std::future::pending::<Result<(), crate::Error>>());
    task.abort();
    let error = super::check_part_task(task.await).unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::StreamIo);
    assert!(error.to_string().contains("multipart upload task failed"));
}

#[tokio::test]
async fn multipart_hash_rejects_source_length_mismatches() {
    use crate::ErrorKind;
    let source = bytes::Bytes::from_static(b"abc");
    for (length, message) in [
        (2, "upload body exceeds declared length"),
        (4, "upload body shorter than declared length"),
    ] {
        let error = super::hash_source(&source, Some(length), LARGE_FILE_LIMIT_BYTES)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StreamIo);
        assert!(error.to_string().contains(message));
    }
    assert_eq!(
        super::hash_source(&source, Some(3), LARGE_FILE_LIMIT_BYTES)
            .await
            .unwrap()
            .to_string(),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
}

#[tokio::test]
async fn multipart_hash_preserves_the_io_cause_for_open_and_read_failures() {
    use crate::files::upload::UploadBody as _;
    use crate::transport::{BoxFuture, RequestBody};
    use std::io::{Error, ErrorKind};

    struct FailedOpen;
    impl crate::files::upload::UploadBody for FailedOpen {
        fn len(&self) -> Option<u64> {
            Some(1)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, Error>> {
            Box::pin(async { Err(Error::new(ErrorKind::NotFound, "source removed")) })
        }
    }

    let open = super::hash_source(&FailedOpen, Some(1), LARGE_FILE_LIMIT_BYTES)
        .await
        .unwrap_err();
    assert_eq!(open.kind(), crate::ErrorKind::StreamIo);
    assert!(open.to_string().contains("opening upload body"));
    let read_failure = crate::UploadStream::new(futures_util::stream::iter([Err(Error::new(
        ErrorKind::BrokenPipe,
        "source closed",
    ))]));
    assert!(!read_failure.replayable());
    let read = super::hash_source(&read_failure, None, LARGE_FILE_LIMIT_BYTES)
        .await
        .unwrap_err();
    assert_eq!(read.kind(), crate::ErrorKind::StreamIo);
    assert!(read.to_string().contains("reading upload body"));
    for (diagnostic, kind) in [(open, ErrorKind::NotFound), (read, ErrorKind::BrokenPipe)] {
        let source = std::error::Error::source(&diagnostic).unwrap();
        assert_eq!(source.downcast_ref::<Error>().unwrap().kind(), kind);
    }
}

#[test]
fn multipart_layout_rejects_zero_size_and_a_single_part() {
    for (length, size, diagnostic) in [
        (10, 0, "part size must not be zero"),
        (10, 10, "large upload requires at least two parts"),
    ] {
        let error = validate_large_layout(length, size).unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
        assert!(error.to_string().contains(diagnostic));
    }
}

#[test]
fn unknown_stream_part_limit_rejects_part_10001() {
    assert!(super::validate_unknown_part_count(9_999, 10_000).is_ok());
    let error = super::validate_unknown_part_count(10_000, 10_000).unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
    assert!(error.to_string().contains("10000"));
}
#[test]
fn validates_large_file_size_and_part_count_boundaries() {
    assert_eq!(
        validate_large_layout(50_000_000_000, 5_000_000).unwrap(),
        10_000
    );
    let error = validate_large_layout(50_000_000_001, 5_000_000).unwrap_err();
    assert!(error.to_string().contains("5000001"));
    assert_eq!(
        validate_large_layout(10_000_000_000_000, 1_000_000_000).unwrap(),
        10_000
    );
    let error = validate_large_layout(10_000_000_000_001, 1_000_000_001).unwrap_err();
    assert!(error.to_string().contains("10 TB"));
}
#[test]
fn checks_part_size_at_the_single_allocation_boundary() {
    assert_eq!(
        checked_part_size(isize::MAX as u64).unwrap(),
        isize::MAX as usize
    );
    assert!(checked_part_size(isize::MAX as u64 + 1).is_err());
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn multipart_rejects_part_size_above_single_allocation_limit() {
    use bytes::Bytes;
    use std::sync::Arc;

    let sim = crate::transport::Simulator::new();
    let bucket = sim.seed("part-allocation-bound");
    let client = crate::Client::new(
        "id",
        "simulator-key",
        crate::ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let files = client.files();
    let options = crate::UploadOptions::default().with_part_size(isize::MAX as u64 + 1);
    let stream = crate::UploadStream::new(futures_util::stream::iter([Ok(Bytes::from_static(
        b"small source",
    ))]));

    // Call the multipart entry points directly: on 64-bit the public service size limit
    // rejects this configuration before either path can check the platform limit.
    let known = files
        .upload_large(&bucket, "known", &Bytes::new(), options.clone(), 0)
        .await;
    let unknown = files
        .upload_unknown(&bucket, "unknown", &stream, options)
        .await;

    for (path, result) in [("known length", known), ("unknown length", unknown)] {
        let error = result.unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
        assert!(
            error.to_string().contains("part size exceeds"),
            "{path}: {error}"
        );
    }
    let calls = sim.calls();
    assert_eq!(calls.get("b2_start_large_file"), None);
    assert_eq!(calls.get("b2_upload_file"), None);
}

#[tokio::test]
async fn multipart_slabs_split_crossing_source_chunks_at_the_limit() {
    use crate::transport::RequestBody;
    use bytes::Bytes;

    fn source() -> RequestBody {
        Box::pin(futures_util::stream::iter([
            Ok(Bytes::from_static(b"ab")),
            Ok(Bytes::from_static(b"cdef")),
        ]))
    }

    let mut stream = source();
    let mut remainder = super::PartChunkReader::default();
    let (first, eof) = super::read_slab(&mut stream, &mut remainder, 3)
        .await
        .unwrap();
    assert_eq!((&first[..], eof), (&b"abc"[..], false));
    let (second, eof) = super::read_slab(&mut stream, &mut remainder, 4)
        .await
        .unwrap();
    assert_eq!((&second[..], eof), (&b"def"[..], true));

    let mut stream = source();
    let mut remainder = super::PartChunkReader::default();
    let mut tasks = tokio::task::JoinSet::new();
    let (first, eof) = super::read_slab_active(&mut stream, &mut remainder, 3, &mut tasks)
        .await
        .unwrap();
    assert_eq!((&first[..], eof), (&b"abc"[..], false));
    let (second, eof) = super::read_slab_active(&mut stream, &mut remainder, 4, &mut tasks)
        .await
        .unwrap();
    assert_eq!((&second[..], eof), (&b"def"[..], true));
}

#[cfg(feature = "simulator")]
mod listing_regression_tests {
    use crate::files::ListUnfinishedOptions;
    use crate::transport::{BoxFuture, HttpTransport, Simulator, TransportError};
    use bytes::Bytes;
    use futures_util::TryStreamExt;
    use http::{Request, Response};
    use serde_json::{Value, json};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[derive(Debug)]
    struct ListingTransport {
        simulator: Simulator,
        requests: Mutex<Vec<(String, Value)>>,
        part_pages: Mutex<VecDeque<Value>>,
        unfinished_pages: Mutex<VecDeque<Value>>,
    }

    impl HttpTransport for ListingTransport {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let path = request.uri().path().to_owned();
            if path.ends_with("b2_list_parts") || path.ends_with("b2_list_unfinished_large_files") {
                let body = serde_json::from_slice(request.body()).unwrap();
                self.requests.lock().unwrap().push((path.clone(), body));
            }
            if path.ends_with("b2_list_parts") {
                let page = self
                    .part_pages
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("unexpected extra part request");
                return Box::pin(async move { Ok(Response::new(Bytes::from(page.to_string()))) });
            }
            if path.ends_with("b2_list_unfinished_large_files")
                && let Some(page) = self.unfinished_pages.lock().unwrap().pop_front()
            {
                return Box::pin(async move { Ok(Response::new(Bytes::from(page.to_string()))) });
            }
            self.simulator.execute(request)
        }
    }

    async fn setup(
        pages: Vec<Value>,
    ) -> (crate::Client, crate::types::BucketId, Arc<ListingTransport>) {
        let simulator = Simulator::new();
        let bucket = simulator.seed("listing-regression");
        let transport = Arc::new(ListingTransport {
            simulator,
            requests: Mutex::new(Vec::new()),
            part_pages: Mutex::new(pages.into()),
            unfinished_pages: Mutex::new(VecDeque::new()),
        });
        let client = crate::Client::new(
            "id",
            "simulator-key",
            crate::ClientOptions::new()
                .with_transport(transport.clone())
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        (client, bucket, transport)
    }

    #[tokio::test]
    async fn unfinished_prefix_is_sent_on_the_wire() {
        let (client, bucket, transport) = setup(vec![]).await;
        let files: Vec<_> = client
            .files()
            .list_unfinished_large_files(
                &bucket,
                Some(ListUnfinishedOptions::default().prefix("foo").page_size(37)),
            )
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        assert!(files.is_empty());
        let requests = transport.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].1["namePrefix"], "foo");
        assert_eq!(requests[0].1["maxFileCount"], 37);
    }

    #[tokio::test]
    async fn empty_unfinished_cursor_ends_pagination() {
        let (client, bucket, transport) = setup(vec![]).await;
        transport
            .unfinished_pages
            .lock()
            .unwrap()
            .push_back(json!({"files": [], "nextFileId": ""}));
        let files: Vec<_> = client
            .files()
            .list_unfinished_large_files(&bucket, None)
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        assert!(files.is_empty());
        assert_eq!(transport.requests.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn unfinished_cursor_fetches_next_page() {
        let (client, bucket, transport) = setup(vec![]).await;
        transport.unfinished_pages.lock().unwrap().extend([
            json!({"files": [], "nextFileId": "next-id"}),
            json!({"files": [], "nextFileId": null}),
        ]);
        let files: Vec<_> = client
            .files()
            .list_unfinished_large_files(&bucket, None)
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        assert!(files.is_empty());
        let requests = transport.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].1["startFileId"], "next-id");
    }

    #[tokio::test]
    async fn zero_next_part_number_ends_pagination() {
        let (client, _, transport) = setup(vec![json!({"parts": [], "nextPartNumber": 0})]).await;
        let id = crate::types::FileId::new("file-id").unwrap();
        let parts: Vec<_> = client
            .files()
            .list_parts(&id, None)
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        assert!(parts.is_empty());
        assert_eq!(transport.requests.lock().unwrap().len(), 1);
    }

    async fn rejects_cursor(next: u32) {
        let (client, _, transport) = setup(vec![
            json!({"parts": [], "nextPartNumber": 10}),
            json!({"parts": [], "nextPartNumber": next}),
        ])
        .await;
        let id = crate::types::FileId::new("file-id").unwrap();
        let result: Result<Vec<_>, _> = client
            .files()
            .list_parts(&id, None)
            .unwrap()
            .try_collect()
            .await;
        let error = result.unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Serialization);
        assert_eq!(
            error.to_string(),
            "serialization error: invalid part listing cursor"
        );
        let requests = transport.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].1["startPartNumber"], 1);
        assert_eq!(requests[1].1["startPartNumber"], 10);
    }

    #[tokio::test]
    async fn backwards_part_cursor_is_a_serialization_error() {
        rejects_cursor(5).await;
    }

    #[tokio::test]
    async fn unchanged_part_cursor_is_a_serialization_error() {
        rejects_cursor(10).await;
    }
}

#[tokio::test]
async fn legacy_range_source_skips_chunks_and_stops_at_requested_length() {
    use crate::files::upload::{ReplayableSource, UploadBody};
    use crate::transport::{BoxFuture, RequestBody};
    use bytes::Bytes;
    use futures_util::TryStreamExt;
    use std::sync::Arc;

    struct Chunks;
    impl UploadBody for Chunks {
        fn len(&self) -> Option<u64> {
            Some(10)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            Box::pin(async {
                Ok(Box::pin(futures_util::stream::iter([
                    Ok(Bytes::from_static(b"ab")),
                    Ok(Bytes::from_static(b"cde")),
                    Ok(Bytes::from_static(b"fghij")),
                ])) as RequestBody)
            })
        }
    }
    let source = super::LegacyRangeSource(Arc::new(Chunks));
    let result = source
        .open_range(3, 5)
        .await
        .unwrap()
        .try_fold(Vec::new(), |mut data, chunk| async move {
            data.extend_from_slice(&chunk);
            Ok(data)
        })
        .await
        .unwrap();
    assert_eq!(result, b"defgh");
    let result = source
        .open_range(7, 2)
        .await
        .unwrap()
        .try_fold(Vec::new(), |mut data, chunk| async move {
            data.extend_from_slice(&chunk);
            Ok(data)
        })
        .await
        .unwrap();
    assert_eq!(result, b"hi");
}

#[tokio::test]
async fn buffered_part_is_consumed_only_after_digest_trailer() {
    use bytes::Bytes;
    use futures_util::StreamExt;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    };
    let consumed = Arc::new(AtomicBool::new(false));
    let (mut stream, length, sha1) = super::part_attempt_body(
        &super::PartPayload::Buffered(Bytes::from_static(b"abc")),
        "0123456789012345678901234567890123456789",
        None,
        consumed.clone(),
        Arc::new(AtomicU8::new(0)),
        Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    assert_eq!(length, 43);
    assert_eq!(sha1, "hex_digits_at_end");
    assert_eq!(stream.next().await.unwrap().unwrap().as_ref(), b"abc");
    assert!(!consumed.load(Ordering::Acquire));
    assert_eq!(stream.next().await.unwrap().unwrap().len(), 40);
    assert!(consumed.load(Ordering::Acquire));
    assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn multipart_slab_allocations_stay_within_the_part_limit() {
    use crate::transport::RequestBody;
    use bytes::Bytes;
    let mut stream: RequestBody = Box::pin(futures_util::stream::iter([
        Ok(Bytes::from_static(b"abcdefgh")),
        Ok(Bytes::from_static(b"i")),
    ]));
    let (slab, eof) = super::read_slab(&mut stream, &mut super::PartChunkReader::default(), 9)
        .await
        .unwrap();
    assert!(!eof);
    assert_eq!(&slab[..], b"abcdefghi");
    assert!(slab.try_into_mut().unwrap().capacity() <= 9);
}

#[tokio::test]
async fn multipart_slab_does_not_grow_when_remaining_capacity_is_sufficient() {
    use crate::transport::RequestBody;
    use bytes::Bytes;
    let mut stream: RequestBody = Box::pin(futures_util::stream::iter([
        Ok(Bytes::from_static(b"abcdefgh")),
        Ok(Bytes::from_static(b"ij")),
        Ok(Bytes::from_static(b"klmnop")),
    ]));
    let (slab, eof) = super::read_slab(&mut stream, &mut super::PartChunkReader::default(), 32)
        .await
        .unwrap();
    assert!(eof);
    assert_eq!(&slab[..], b"abcdefghijklmnop");
    assert_eq!(slab.try_into_mut().unwrap().capacity(), 16);
}
