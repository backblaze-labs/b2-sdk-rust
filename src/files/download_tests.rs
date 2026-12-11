use super::{DownloadOptions, InvalidRangeResponse, Verification};
use crate::transport::{BoxFuture, HttpTransport, ResponseBody, TransportError};
use crate::types::FileId;
use crate::{Client, ClientOptions, ErrorKind};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{Method, Request, Response, StatusCode, header};
use std::error::Error as _;
use std::sync::Arc;

#[derive(Debug)]
struct RangeNotSatisfiable {
    expected_range: Option<&'static str>,
    content_range: &'static str,
    file_ids: &'static [&'static str],
}

impl HttpTransport for RangeNotSatisfiable {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        assert!(request.uri().path().ends_with("/b2_authorize_account"));
        let body = Bytes::from_static(include_bytes!(
            "../../tests/fixtures/v4/authorize_account_master.json"
        ));
        Box::pin(async move { Ok(Response::new(body)) })
    }

    fn execute_stream(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
        assert_eq!(request.method(), Method::GET);
        assert!(request.uri().path().ends_with("/b2_download_file_by_id"));
        assert_eq!(
            request
                .headers()
                .get(header::RANGE)
                .map(|v| v.to_str().unwrap()),
            self.expected_range
        );
        let body: ResponseBody = Box::pin(futures_util::stream::empty());
        let mut response = Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, self.content_range);
        for &id in self.file_ids {
            response = response.header("x-bz-file-id", id);
        }
        let response = response.body(body).unwrap();
        Box::pin(async move { Ok(response) })
    }
}

async fn download_client(
    expected_range: Option<&'static str>,
    content_range: &'static str,
    file_ids: &'static [&'static str],
) -> Client {
    let transport = Arc::new(RangeNotSatisfiable {
        expected_range,
        content_range,
        file_ids,
    });
    Client::new(
        "test-key-id",
        "test-key",
        ClientOptions::new().with_transport(transport),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn whole_object_416_returns_http_error() {
    let result = download_client(None, "bytes */3", &[])
        .await
        .files()
        .download_by_id(&FileId::new("file-id").unwrap(), DownloadOptions::default())
        .await;
    let Err(error) = result else {
        panic!("whole-object download unexpectedly accepted HTTP 416");
    };
    assert_eq!(error.kind(), ErrorKind::Api);
    assert_eq!(error.status(), Some(416));
}

#[tokio::test]
async fn ranged_416_returns_empty_stream() {
    for (offset, range, content_range, file_ids) in [
        (3, "bytes=3-", "bytes */3", &[][..]),
        (4, "bytes=4-", "bytes */3", &["file-id"][..]),
        (2, "bytes=2-", "bytes */invalid", &[][..]),
        (2, "bytes=2-", "bytes */+3", &[][..]),
        (2, "bytes=2-", "items */3", &[][..]),
    ] {
        let mut reader = download_client(Some(range), content_range, file_ids)
            .await
            .files()
            .download_by_id(
                &FileId::new("file-id").unwrap(),
                DownloadOptions::default().with_range(offset, -1),
            )
            .await
            .unwrap();
        assert_eq!(reader.metadata().content_length, 0);
        assert_eq!(
            reader.metadata().file_id.as_ref().map(FileId::as_str),
            file_ids.first().copied()
        );
        assert!(reader.next().await.is_none());
        assert_eq!(reader.verification(), Verification::Unavailable);
    }
}

#[tokio::test]
async fn ranged_416_rejects_satisfiable_offset() {
    for content_range in ["bytes */3", "Bytes */3"] {
        let result = download_client(Some("bytes=2-2"), content_range, &[])
            .await
            .files()
            .download_by_id(
                &FileId::new("file-id").unwrap(),
                DownloadOptions::default().with_range(2, 1),
            )
            .await;
        let Err(error) = result else {
            panic!("download accepted HTTP 416 for a satisfiable range: {content_range}");
        };
        assert_eq!(error.kind(), ErrorKind::StreamIo);
        assert!(!error.is_retryable());
        assert!(error.source().unwrap().is::<InvalidRangeResponse>());
    }
}

#[tokio::test]
async fn ranged_416_rejects_mismatched_response_file_ids() {
    const OTHER_VERSION: &str = "unexpected-file-id-canary";
    for file_ids in [&[OTHER_VERSION][..], &["file-id", OTHER_VERSION][..]] {
        let result = download_client(Some("bytes=3-"), "bytes */3", file_ids)
            .await
            .files()
            .download_by_id(
                &FileId::new("file-id").unwrap(),
                DownloadOptions::default().with_range(3, -1),
            )
            .await;
        let Err(error) = result else {
            panic!("by-ID download accepted a ranged HTTP 416 for a different file version");
        };
        assert_eq!(error.kind(), ErrorKind::Serialization);
        assert!(!error.is_retryable());
        assert!(
            error
                .to_string()
                .contains("response file ID does not match request")
        );
        assert!(!format!("{error} {error:?}").contains(OTHER_VERSION));
    }
}

#[tokio::test(start_paused = true)]
async fn resume_budget_resets_only_after_nonempty_progress() {
    let mut reader = download_client(Some("bytes=3-"), "bytes */3", &[])
        .await
        .files()
        .download_by_id(
            &FileId::new("file-id").unwrap(),
            DownloadOptions::default().with_range(3, -1),
        )
        .await
        .unwrap();
    reader.finished = false;
    reader.remaining = Some(2);
    reader.attempts = 19;
    reader.allow_resume = true;
    reader.body = Box::pin(futures_util::stream::iter([
        Ok(Bytes::new()),
        Ok(Bytes::from_static(b"a")),
    ]));
    assert_eq!(reader.next().await.unwrap().unwrap(), Bytes::new());
    assert_eq!(reader.attempts, 19);
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"a")
    );
    assert_eq!(reader.attempts, 0);
}

#[tokio::test(start_paused = true)]
async fn repeated_short_resume_responses_share_the_request_budget() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct RepeatedShortResponse(AtomicUsize);

    impl HttpTransport for RepeatedShortResponse {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            assert!(request.uri().path().ends_with("/b2_authorize_account"));
            let body = Bytes::from_static(include_bytes!(
                "../../tests/fixtures/v4/authorize_account_master.json"
            ));
            Box::pin(async move { Ok(Response::new(body)) })
        }

        fn execute_stream(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let attempt = self.0.fetch_add(1, Ordering::Relaxed);
            assert!(
                attempt < 21,
                "download exceeded its 20-request budget after progress"
            );
            let response = if attempt == 0 {
                assert!(!request.headers().contains_key(header::RANGE));
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_LENGTH, "2")
                    .header("x-bz-file-id", "file-id")
            } else {
                assert_eq!(request.headers()[header::RANGE], "bytes=1-");
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_LENGTH, "1")
                    .header(header::CONTENT_RANGE, "bytes 1-1/2")
            };
            let body: ResponseBody = if attempt == 0 {
                Box::pin(futures_util::stream::iter([Ok(Bytes::from_static(b"a"))]))
            } else {
                Box::pin(futures_util::stream::empty())
            };
            Box::pin(async move { Ok(response.body(body).unwrap()) })
        }
    }

    let transport = Arc::new(RepeatedShortResponse::default());
    let client = Client::new(
        "test-key-id",
        "test-key",
        ClientOptions::new().with_transport(transport.clone()),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_by_id(&FileId::new("file-id").unwrap(), DownloadOptions::default())
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"a")
    );
    let error = reader.next().await.unwrap().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StreamIo);
    assert!(
        error
            .to_string()
            .contains("download ended before Content-Length")
    );
    assert_eq!(transport.0.load(Ordering::Relaxed), 21);
    assert!(reader.next().await.is_none());
    assert_eq!(reader.verification(), Verification::Unavailable);
}

#[test]
fn download_metadata_debug_keeps_length_and_redacts_response_values() {
    let metadata = super::DownloadMetadata {
        content_length: 42,
        file_id: Some(FileId::new("private-version").unwrap()),
        content_type: Some("private-content-type".into()),
        content_sha1: Some("private-checksum".into()),
        file_info: std::collections::BTreeMap::from([("key".into(), "private-value".into())]),
    };
    let debug = format!("{metadata:?}");
    assert!(
        debug.contains("content_length: 42") && debug.contains("[REDACTED]"),
        "{debug}"
    );
    assert!(!debug.contains("private-"), "{debug}");
}
