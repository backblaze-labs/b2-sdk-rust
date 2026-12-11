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
    let mut remainder = Bytes::new();
    let (first, eof) = super::read_slab(&mut stream, &mut remainder, 3)
        .await
        .unwrap();
    assert_eq!((&first[..], eof), (&b"abc"[..], false));
    let (second, eof) = super::read_slab(&mut stream, &mut remainder, 4)
        .await
        .unwrap();
    assert_eq!((&second[..], eof), (&b"def"[..], true));

    let mut stream = source();
    let mut remainder = Bytes::new();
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
