#![cfg(feature = "unstable-data-plane")]
//! Download contracts through the public client and scripted transport.
use b2_sdk::files::download::DownloadOptions;
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::BucketName;
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{Request, Response};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Mock {
    requests: Mutex<Vec<(String, String, String, String)>>,
    empty_chunk_first: bool,
    advertised_length: Option<u64>,
}
impl HttpTransport for Mock {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        let response = if path.ends_with("b2_authorize_account") {
            Response::new(Bytes::copy_from_slice(include_bytes!(
                "../src/transport/fixtures/authorize_account_master.json"
            )))
        } else {
            self.requests.lock().unwrap().push((
                path,
                request.method().to_string(),
                request
                    .headers()
                    .get("accept-encoding")
                    .and_then(|h| h.to_str().ok())
                    .unwrap_or("")
                    .to_owned(),
                request
                    .headers()
                    .get("authorization")
                    .and_then(|h| h.to_str().ok())
                    .unwrap_or("")
                    .to_owned(),
            ));
            let mut response = Response::builder()
                .status(200)
                .header("content-length", self.advertised_length.unwrap_or(3))
                .header("content-type", "text/plain")
                .header(
                    "x-bz-content-sha1",
                    "a9993e364706816aba3e25717850c26c9cd0d89d",
                );
            if self.advertised_length.is_none() {
                response = response.header("x-bz-file-id", "file-id");
            }
            response.body(Bytes::from_static(b"abc")).unwrap()
        };
        Box::pin(async move { Ok(response) })
    }
    fn execute_stream(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>> {
        let future = self.execute(request);
        let empty_chunk_first = self.empty_chunk_first;
        Box::pin(async move {
            let (parts, body) = future.await?.into_parts();
            let stream: b2_sdk::transport::ResponseBody = Box::pin(futures_util::stream::iter(
                empty_chunk_first
                    .then(|| Ok(Bytes::new()))
                    .into_iter()
                    .chain([Ok(body)]),
            ));
            Ok(Response::from_parts(parts, stream))
        })
    }
}
#[tokio::test]
async fn download_by_name_returns_stream_and_metadata() {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketName::new("example-bucket").unwrap();
    fn assert_send<T: Send>(_: &T) {}
    let files = client.files();
    let future = files.download_content(&bucket, "a b+c/é.txt", DownloadOptions::default());
    assert_send(&future);
    let reader = future.await.unwrap();
    assert_eq!(reader.metadata().content_length, 3);
    assert_eq!(
        reader.metadata().content_type.as_deref(),
        Some("text/plain")
    );
    assert_eq!(
        reader.metadata().file_id.as_ref().unwrap().as_str(),
        "file-id"
    );
    let chunks: Vec<_> = reader.collect().await;
    assert_eq!(chunks.len(), 1);
    assert_eq!(
        chunks.into_iter().next().unwrap().unwrap(),
        Bytes::from_static(b"abc")
    );
    assert_eq!(
        mock.requests.lock().unwrap().as_slice(),
        &[(
            "/file/example-bucket/a%20b%2Bc/%C3%A9.txt".into(),
            "GET".into(),
            "identity".into(),
            "4_0000000000000000000000000_00000000_000000_acct_EXAMPLE_TOKEN".into()
        )]
    );
}

#[tokio::test]
async fn range_header_forms_and_invalid_offsets() {
    #[derive(Debug, Default)]
    struct Ranges {
        calls: Mutex<Vec<Option<String>>>,
    }
    impl HttpTransport for Ranges {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let path = request.uri().path();
            let response = if path.ends_with("b2_authorize_account") {
                Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                )))
            } else {
                let range = request
                    .headers()
                    .get("range")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                self.calls.lock().unwrap().push(range.clone());
                let mut builder = Response::builder().header("content-length", "3");
                if range.as_deref() == Some("bytes=2-4") || range.as_deref() == Some("bytes=2-") {
                    builder = builder.status(206).header("content-range", "bytes 2-4/5");
                } else {
                    builder = builder.status(200);
                }
                builder.body(Bytes::from_static(b"abc")).unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
        fn execute_stream(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let future = self.execute(request);
            Box::pin(async move {
                let (parts, body) = future.await?.into_parts();
                let stream: b2_sdk::transport::ResponseBody =
                    Box::pin(futures_util::stream::once(async move { Ok(body) }));
                Ok(Response::from_parts(parts, stream))
            })
        }
    }
    let mock = Arc::new(Ranges::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketName::new("bucket").unwrap();
    for (offset, length) in [(0, -1), (2, -1), (2, 3), (0, 3)] {
        let reader = client
            .files()
            .download_content(
                &bucket,
                "name",
                DownloadOptions::default().with_range(offset, length),
            )
            .await
            .unwrap();
        let bytes: Vec<_> = reader.collect().await;
        assert_eq!(bytes[0].as_ref().unwrap(), &Bytes::from_static(b"abc"));
    }
    let reader = client
        .files()
        .download_content(&bucket, "name", DownloadOptions::default().with_range(1, 0))
        .await
        .unwrap();
    assert!(reader.collect::<Vec<_>>().await.is_empty());
    assert!(
        client
            .files()
            .download_content(
                &bucket,
                "name",
                DownloadOptions::default().with_range(-1, 1)
            )
            .await
            .is_err()
    );
    let error = match client
        .files()
        .download_content(
            &bucket,
            "name",
            DownloadOptions::default().with_range(-1, 0),
        )
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("negative offset accepted for zero length"),
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert_eq!(
        mock.calls.lock().unwrap().as_slice(),
        &[
            None,
            Some("bytes=2-".into()),
            Some("bytes=2-4".into()),
            Some("bytes=0-2".into())
        ]
    );
}

#[tokio::test]
async fn range_validation_rejects_bad_replies() {
    use b2_sdk::files::download::InvalidRangeResponse;
    use std::error::Error as _;
    #[derive(Debug)]
    struct Reply {
        status: u16,
        length: Option<&'static str>,
        range: Option<&'static str>,
        calls: Mutex<usize>,
    }
    impl HttpTransport for Reply {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if req.uri().path().ends_with("b2_authorize_account") {
                Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                )))
            } else {
                *self.calls.lock().unwrap() += 1;
                let mut builder = Response::builder().status(self.status);
                if let Some(v) = self.length {
                    builder = builder.header("content-length", v);
                }
                if let Some(v) = self.range {
                    builder = builder.header("content-range", v);
                }
                builder.body(Bytes::from_static(b"abc")).unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let future = self.execute(req);
            Box::pin(async move {
                let (parts, body) = future.await?.into_parts();
                let stream: b2_sdk::transport::ResponseBody =
                    Box::pin(futures_util::stream::once(async move { Ok(body) }));
                Ok(Response::from_parts(parts, stream))
            })
        }
    }
    let cases = [
        (0, -1, 206, Some("3"), Some("bytes 0-2/3")),
        (0, -1, 206, Some("2"), Some("bytes 2-3/6")),
        (0, -1, 206, Some("2"), Some("bytes 0-1/6")),
        (0, -1, 206, Some("2"), Some("bytes 1-2/2")),
        (0, -1, 206, Some("2"), None),
        (2, 3, 200, Some("3"), None),
        (0, 3, 200, Some("4"), None),
        (2, 3, 206, Some("3"), Some("bytes 1-3/5")),
        (2, 3, 206, Some("3"), Some("bytes 2-1/5")),
        (2, 3, 206, Some("3"), Some("bytes 2-1/2")),
        (2, 3, 206, Some("3"), Some("bytes +2-4/5")),
        (2, 3, 206, Some("3"), Some("bytes 2-4/4")),
        (2, 3, 206, Some("3"), Some("bytes 2-4/1")),
        (2, 3, 206, Some("3"), Some("bytes 2-3/5")),
        (2, 3, 206, None, Some("bytes 2-4/5")),
        (2, 3, 206, Some("2"), Some("bytes 2-4/5")),
        (0, 3, 200, None, None),
    ];
    for (offset, length, status, content_length, content_range) in cases {
        let mock = Arc::new(Reply {
            status,
            length: content_length,
            range: content_range,
            calls: Mutex::new(0),
        });
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let result = client
            .files()
            .download_content(
                &BucketName::new("bucket").unwrap(),
                "name",
                DownloadOptions::default().with_range(offset, length),
            )
            .await;
        let error = match result {
            Ok(_) => panic!("accepted bad reply {status} {content_range:?} {content_length:?}"),
            Err(e) => e,
        };
        assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
        assert_eq!(*mock.calls.lock().unwrap(), 1);
        if content_range == Some("bytes 2-4/1") {
            assert!(error.to_string().contains("invalid Content-Range bounds"));
        }
        assert!(
            error
                .source()
                .unwrap()
                .downcast_ref::<InvalidRangeResponse>()
                .is_some()
        );
    }
}

#[tokio::test]
async fn checksum_verification_full_partial_and_large() {
    use b2_sdk::files::download::Verification;
    #[derive(Debug)]
    struct DigestReply {
        range: bool,
        digest: &'static str,
        large: Option<&'static str>,
    }
    impl HttpTransport for DigestReply {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if request.uri().path().ends_with("b2_authorize_account") {
                Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                )))
            } else {
                let mut builder = Response::builder()
                    .status(if self.range { 206 } else { 200 })
                    .header("content-length", "3")
                    .header("x-bz-content-sha1", self.digest);
                if self.range {
                    builder = builder.header("content-range", "bytes 0-2/3");
                }
                if let Some(value) = self.large {
                    builder = builder.header("x-bz-info-large_file_sha1", value);
                }
                builder.body(Bytes::from_static(b"abc")).unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
        fn execute_stream(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let future = self.execute(request);
            Box::pin(async move {
                let (parts, body) = future.await?.into_parts();
                let stream: b2_sdk::transport::ResponseBody =
                    Box::pin(futures_util::stream::iter([
                        Ok(body.slice(..1)),
                        Ok(body.slice(1..)),
                    ]));
                Ok(Response::from_parts(parts, stream))
            })
        }
    }
    let cases = [
        (false, "abc", None, DownloadOptions::default(), false),
        (
            false,
            "z012345678901234567890123456789012345678",
            None,
            DownloadOptions::default(),
            false,
        ),
        (
            true,
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            None,
            DownloadOptions::default().with_range(0, 3),
            false,
        ),
        (
            false,
            "0000000000000000000000000000000000000000",
            None,
            DownloadOptions::default(),
            true,
        ),
        (
            true,
            "0000000000000000000000000000000000000000",
            None,
            DownloadOptions::default().with_range(0, 3),
            true,
        ),
        (
            false,
            "none",
            Some("a9993e364706816aba3e25717850c26c9cd0d89d"),
            DownloadOptions::default(),
            false,
        ),
        (false, "none", None, DownloadOptions::default(), false),
        (
            false,
            "unverified:0000000000000000000000000000000000000000",
            None,
            DownloadOptions::default(),
            true,
        ),
        (
            false,
            "unverified:a9993e364706816aba3e25717850c26c9cd0d89d",
            None,
            DownloadOptions::default(),
            false,
        ),
        (
            false,
            "unverified:A9993E364706816ABA3E25717850C26C9CD0D89D",
            None,
            DownloadOptions::default(),
            false,
        ),
    ];
    for (range, digest, large, options, mismatch) in cases {
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(Arc::new(DigestReply {
                range,
                digest,
                large,
            })),
        )
        .await
        .unwrap();
        let mut reader = client
            .files()
            .download_content(&BucketName::new("bucket").unwrap(), "name", options)
            .await
            .unwrap();
        let has_digest = !matches!(
            digest,
            "none" | "abc" | "z012345678901234567890123456789012345678"
        );
        if !has_digest {
            assert_eq!(reader.metadata().content_sha1, None);
        }
        if digest.starts_with("unverified:") {
            assert_eq!(
                reader.metadata().content_sha1.as_deref(),
                digest
                    .strip_prefix("unverified:")
                    .map(|value| value.to_ascii_lowercase())
                    .as_deref()
            );
        }
        assert_eq!(reader.next().await.unwrap().unwrap(), &b"a"[..]);
        assert_eq!(reader.verification(), Verification::Pending);
        let final_chunk = reader.next().await.unwrap();
        if mismatch {
            assert_eq!(
                final_chunk.unwrap_err().kind(),
                b2_sdk::ErrorKind::ChecksumMismatch
            );
            assert_eq!(reader.verification(), Verification::Failed);
        } else {
            assert_eq!(final_chunk.unwrap(), &b"bc"[..]);
            assert_eq!(
                reader.verification(),
                if large.is_some() || has_digest {
                    Verification::Verified
                } else {
                    Verification::Unavailable
                }
            );
        }
        assert!(reader.next().await.is_none());
    }
}

#[tokio::test]
async fn partial_range_not_verified() {
    use b2_sdk::files::download::Verification;
    #[derive(Debug)]
    struct Partial;
    impl HttpTransport for Partial {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if req.uri().path().ends_with("b2_authorize_account") {
                Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                )))
            } else {
                let at_zero = req.headers().get("range").is_some_and(|v| v == "bytes=0-1");
                Response::builder()
                    .status(206)
                    .header("content-length", "2")
                    .header(
                        "content-range",
                        if at_zero {
                            "bytes 0-1/3"
                        } else {
                            "bytes 1-2/3"
                        },
                    )
                    .header(
                        "x-bz-content-sha1",
                        "0000000000000000000000000000000000000000",
                    )
                    .body(Bytes::from_static(if at_zero { b"ab" } else { b"bc" }))
                    .unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let future = self.execute(req);
            Box::pin(async move {
                let (parts, body) = future.await?.into_parts();
                let stream: b2_sdk::transport::ResponseBody =
                    Box::pin(futures_util::stream::once(async move { Ok(body) }));
                Ok(Response::from_parts(parts, stream))
            })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Partial)),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default().with_range(1, 2),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"bc")
    );
    assert!(reader.next().await.is_none());
    assert_eq!(reader.verification(), Verification::Unavailable);
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default().with_range(0, 2),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"ab")
    );
    assert!(reader.next().await.is_none());
    assert_eq!(reader.verification(), Verification::Unavailable);
}

#[tokio::test]
async fn range_past_end_yields_empty_stream() {
    use b2_sdk::files::download::Verification;
    #[derive(Debug)]
    struct PastEnd;
    impl HttpTransport for PastEnd {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if req.uri().path().ends_with("b2_authorize_account") {
                Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                )))
            } else {
                Response::builder().status(416).body(Bytes::new()).unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let future = self.execute(req);
            Box::pin(async move {
                let (parts, body) = future.await?.into_parts();
                let stream: b2_sdk::transport::ResponseBody =
                    Box::pin(futures_util::stream::once(async move { Ok(body) }));
                Ok(Response::from_parts(parts, stream))
            })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(PastEnd)),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default().with_range(99, -1),
        )
        .await
        .unwrap();
    assert!(reader.next().await.is_none());
    assert_eq!(reader.verification(), Verification::Unavailable);
}

#[tokio::test(start_paused = true)]
async fn midstream_failure_resumes_at_offset_by_id() {
    #[derive(Debug, Default)]
    struct Broken {
        calls: Mutex<Vec<(String, Option<String>)>>,
    }
    impl HttpTransport for Broken {
        fn execute(
            &self,
            _request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let path = request.uri().path_and_query().unwrap().as_str().to_owned();
            let range = request
                .headers()
                .get("range")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let mut calls = self.calls.lock().unwrap();
            calls.push((path, range));
            let first = calls.len() == 1;
            drop(calls);
            let stream: b2_sdk::transport::ResponseBody = if first {
                Box::pin(futures_util::stream::iter(vec![
                    Ok(Bytes::from_static(b"ab")),
                    Err(TransportError::new("connection dropped")),
                ]))
            } else {
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from_static(
                    b"c",
                ))]))
            };
            let response = if first {
                Response::builder()
                    .status(200)
                    .header("content-length", "3")
                    .header("x-bz-file-id", "file-id")
                    .header(
                        "x-bz-content-sha1",
                        "a9993e364706816aba3e25717850c26c9cd0d89d",
                    )
                    .body(stream)
                    .unwrap()
            } else {
                Response::builder()
                    .status(206)
                    .header("content-length", "1")
                    .header("content-range", "bytes 2-2/3")
                    .body(stream)
                    .unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
    }
    let mock = Arc::new(Broken::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"ab")
    );
    let before_retry = tokio::time::Instant::now();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"c")
    );
    assert!(
        before_retry.elapsed() >= std::time::Duration::from_millis(900),
        "resume must apply retry backoff"
    );
    assert!(reader.next().await.is_none());
    assert_eq!(
        reader.verification(),
        b2_sdk::files::download::Verification::Verified
    );
    assert_eq!(
        mock.calls.lock().unwrap().as_slice(),
        &[
            ("/file/bucket/name".into(), None),
            (
                "/b2api/v4/b2_download_file_by_id?fileId=file-id".into(),
                Some("bytes=2-".into())
            )
        ]
    );
}

#[tokio::test]
async fn async_read_delivers_all_bytes_and_verifies() {
    use b2_sdk::files::download::Verification;
    use tokio::io::AsyncReadExt;
    let mock = Arc::new(Mock {
        empty_chunk_first: true,
        ..Mock::default()
    });
    let client = Client::new("id", "secret", ClientOptions::new().with_transport(mock))
        .await
        .unwrap();
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(reader.read(&mut []).await.unwrap(), 0);
    assert_eq!(reader.verification(), Verification::Pending);
    let mut data = Vec::new();
    reader.read_to_end(&mut data).await.unwrap();
    assert_eq!(data, b"abc");
    assert_eq!(reader.verification(), Verification::Verified);
}

#[tokio::test]
async fn download_progress_preserves_known_total_when_length_exceeds_i64() {
    let totals = Arc::new(Mutex::new(Vec::new()));
    let observed = totals.clone();
    let length = i64::MAX as u64 + 1;
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Mock {
            advertised_length: Some(length),
            ..Mock::default()
        })),
    )
    .await
    .unwrap();
    let reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default()
                .with_progress(move |done, total| observed.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    assert_eq!(reader.metadata().content_length, length);
    let chunks: Vec<_> = reader.collect().await;
    assert_eq!(chunks[0].as_ref().unwrap().as_ref(), b"abc");
    assert_eq!(
        chunks[1].as_ref().unwrap_err().kind(),
        b2_sdk::ErrorKind::StreamIo
    );
    assert_eq!(totals.lock().unwrap().last(), Some(&(3, Some(length))));
}

#[tokio::test]
async fn resume_without_file_id_surfaces_error_once() {
    #[derive(Debug, Default)]
    struct Broken(Mutex<usize>);
    impl HttpTransport for Broken {
        fn execute(
            &self,
            _req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            *self.0.lock().unwrap() += 1;
            let body: b2_sdk::transport::ResponseBody = Box::pin(futures_util::stream::iter(vec![
                Ok(Bytes::from_static(b"ab")),
                Err(TransportError::new("dropped")),
            ]));
            Box::pin(async move {
                Ok(Response::builder()
                    .status(200)
                    .header("content-length", "3")
                    .body(body)
                    .unwrap())
            })
        }
    }
    let mock = Arc::new(Broken::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"ab")
    );
    assert_eq!(
        reader.next().await.unwrap().unwrap_err().kind(),
        b2_sdk::ErrorKind::Transport
    );
    assert!(reader.next().await.is_none());
    assert_eq!(
        reader.verification(),
        b2_sdk::files::download::Verification::Unavailable
    );
    assert_eq!(*mock.0.lock().unwrap(), 1);
}

#[tokio::test]
async fn download_drop_cancels_response_body() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll};
    struct Pending(Arc<AtomicBool>);
    impl Drop for Pending {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    impl futures_util::Stream for Pending {
        type Item = Result<Bytes, TransportError>;
        fn poll_next(
            self: std::pin::Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Self::Item>> {
            Poll::Pending
        }
    }
    #[derive(Debug)]
    struct Cancellable(Arc<AtomicBool>);
    impl HttpTransport for Cancellable {
        fn execute(
            &self,
            _req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let stream: b2_sdk::transport::ResponseBody = Box::pin(Pending(self.0.clone()));
            Box::pin(async move {
                Ok(Response::builder()
                    .header("content-length", "1")
                    .body(stream)
                    .unwrap())
            })
        }
    }
    let dropped = Arc::new(AtomicBool::new(false));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Cancellable(dropped.clone()))),
    )
    .await
    .unwrap();
    let reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
        .unwrap();
    fn assert_send<T: Send>(_: &T) {}
    assert_send(&reader);
    assert!(!dropped.load(Ordering::SeqCst));
    drop(reader);
    assert!(dropped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn download_refreshes_once_and_classifies_404() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug, Default)]
    struct Responses {
        auth: AtomicUsize,
        calls: AtomicUsize,
    }
    impl HttpTransport for Responses {
        fn execute(
            &self,
            _req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.auth.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            assert!(req.headers().get("authorization").unwrap().is_sensitive());
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let (status, bytes) = match n {
                0 => (
                    401,
                    Bytes::from_static(
                        br#"{"status":401,"code":"expired_auth_token","message":"expired"}"#,
                    ),
                ),
                1 => (200, Bytes::from_static(b"abc")),
                _ => (
                    404,
                    Bytes::from_static(br#"{"status":404,"code":"not_found","message":"missing"}"#),
                ),
            };
            let body: b2_sdk::transport::ResponseBody =
                Box::pin(futures_util::stream::once(async move { Ok(bytes) }));
            let mut response = Response::builder().status(status);
            if status == 200 {
                response = response.header("content-length", "3");
            }
            Box::pin(async move { Ok(response.body(body).unwrap()) })
        }
    }
    let mock = Arc::new(Responses::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketName::new("bucket").unwrap();
    let reader = client
        .files()
        .download_content(&bucket, "name", DownloadOptions::default())
        .await
        .unwrap();
    assert_eq!(reader.collect::<Vec<_>>().await.len(), 1);
    let err = match client
        .files()
        .download_content(&bucket, "missing", DownloadOptions::default())
        .await
    {
        Ok(_) => panic!("missing file succeeded"),
        Err(e) => e,
    };
    assert!(err.is_not_found());
    assert_eq!(err.status(), Some(404));
    assert_eq!(mock.auth.load(Ordering::SeqCst), 2);
    assert_eq!(mock.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn missing_content_length_rejected_before_body() {
    #[derive(Debug)]
    struct Missing;
    impl HttpTransport for Missing {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let body: b2_sdk::transport::ResponseBody = Box::pin(futures_util::stream::pending());
            Box::pin(async move { Ok(Response::new(body)) })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Missing)),
    )
    .await
    .unwrap();
    let err = match client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
    {
        Ok(_) => panic!("missing length accepted"),
        Err(e) => e,
    };
    assert_eq!(err.kind(), b2_sdk::ErrorKind::StreamIo);
}

#[tokio::test(start_paused = true)]
async fn initial_transient_download_retries_without_reauthorizing() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug, Default)]
    struct Retry {
        auth: AtomicUsize,
        attempts: AtomicUsize,
    }
    impl HttpTransport for Retry {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.auth.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let n = self.attempts.fetch_add(1, Ordering::SeqCst);
            let body: b2_sdk::transport::ResponseBody =
                Box::pin(futures_util::stream::once(async move {
                    Ok(Bytes::from_static(b"abc"))
                }));
            let response = if n == 0 {
                Response::builder()
                    .status(503)
                    .header("retry-after", "1")
                    .body(body)
                    .unwrap()
            } else {
                Response::builder()
                    .status(200)
                    .header("content-length", "3")
                    .body(body)
                    .unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
    }
    let mock = Arc::new(Retry::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.collect::<Vec<_>>().await[0].as_ref().unwrap(),
        &Bytes::from_static(b"abc")
    );
    assert_eq!(mock.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(mock.auth.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn retry_budget_is_shared_across_initial_and_resume_requests() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug, Default)]
    struct RetryBudget {
        auth: AtomicUsize,
        calls: Mutex<Vec<String>>,
    }
    impl HttpTransport for RetryBudget {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.auth.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let path = request.uri().path_and_query().unwrap().as_str().to_owned();
            let n = {
                let mut calls = self.calls.lock().unwrap();
                calls.push(path);
                calls.len()
            };
            let body: b2_sdk::transport::ResponseBody = if n == 3 {
                Box::pin(futures_util::stream::iter(vec![Err(TransportError::new(
                    "connection dropped",
                ))]))
            } else {
                Box::pin(futures_util::stream::empty())
            };
            let response = if n == 3 {
                Response::builder()
                    .status(200)
                    .header("content-length", "3")
                    .header("x-bz-file-id", "file-id")
                    .body(body)
                    .unwrap()
            } else {
                Response::builder()
                    .status(503)
                    .header("retry-after", "1")
                    .body(body)
                    .unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
    }
    let mock = Arc::new(RetryBudget::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap_err().status(),
        Some(503)
    );
    assert!(reader.next().await.is_none());
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 20);
    assert!(calls[..3].iter().all(|path| path == "/file/bucket/name"));
    assert!(
        calls[3..]
            .iter()
            .all(|path| path == "/b2api/v4/b2_download_file_by_id?fileId=file-id")
    );
    assert_eq!(mock.auth.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn download_metadata_decodes_info_headers() {
    #[derive(Debug)]
    struct Metadata;
    impl HttpTransport for Metadata {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let body: b2_sdk::transport::ResponseBody =
                Box::pin(futures_util::stream::once(async {
                    Ok(Bytes::from_static(b"abc"))
                }));
            let response = Response::builder()
                .status(200)
                .header("content-length", "3")
                .header(
                    "x-bz-content-sha1",
                    "a9993e364706816aba3e25717850c26c9cd0d89d",
                )
                .header("x-bz-info-user%20note", "a%20b%2Bc%2F%C3%A9")
                .body(body)
                .unwrap();
            Box::pin(async move { Ok(response) })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Metadata)),
    )
    .await
    .unwrap();
    let reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.metadata().content_sha1.as_deref(),
        Some("a9993e364706816aba3e25717850c26c9cd0d89d")
    );
    assert_eq!(
        reader
            .metadata()
            .file_info
            .get("user note")
            .map(String::as_str),
        Some("a b+c/é")
    );
}

#[tokio::test]
async fn range_overflow_is_invalid_before_any_request() {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default().with_range(i64::MAX, 2),
        )
        .await;
    let error = match result {
        Ok(_) => panic!("overflowing range accepted"),
        Err(e) => e,
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(mock.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn download_rejects_non_200_206_success_status() {
    #[derive(Debug)]
    struct Created;
    impl HttpTransport for Created {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let body: b2_sdk::transport::ResponseBody =
                Box::pin(futures_util::stream::once(async {
                    Ok(Bytes::from_static(b"abc"))
                }));
            Box::pin(async move {
                Ok(Response::builder()
                    .status(201)
                    .header("content-length", "3")
                    .body(body)
                    .unwrap())
            })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Created)),
    )
    .await
    .unwrap();
    let error = match client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
    {
        Ok(_) => panic!("unexpected success status accepted"),
        Err(e) => e,
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Api);
    assert_eq!(error.status(), Some(201));
}

#[tokio::test(start_paused = true)]
async fn resume_rejects_changed_total_before_yielding_bytes() {
    #[derive(Debug, Default)]
    struct Changed(Mutex<usize>);
    impl HttpTransport for Changed {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let mut calls = self.0.lock().unwrap();
            *calls += 1;
            let first = *calls == 1;
            let body: b2_sdk::transport::ResponseBody = if first {
                Box::pin(futures_util::stream::iter(vec![
                    Ok(Bytes::from_static(b"ab")),
                    Err(TransportError::new("dropped")),
                ]))
            } else {
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from_static(
                    b"cd",
                ))]))
            };
            let response = if first {
                Response::builder()
                    .status(200)
                    .header("content-length", "3")
                    .header("x-bz-file-id", "id")
                    .body(body)
                    .unwrap()
            } else {
                Response::builder()
                    .status(206)
                    .header("content-length", "2")
                    .header("content-range", "bytes 2-3/4")
                    .body(body)
                    .unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
    }
    let mock = Arc::new(Changed::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"ab")
    );
    let err = reader.next().await.unwrap().unwrap_err();
    assert_eq!(err.kind(), b2_sdk::ErrorKind::StreamIo);
    assert!(
        std::error::Error::source(&err)
            .unwrap()
            .is::<b2_sdk::files::download::InvalidRangeResponse>()
    );
    assert!(reader.next().await.is_none());
    assert_eq!(*mock.0.lock().unwrap(), 2);
}

#[tokio::test(start_paused = true)]
async fn resume_before_first_byte_accepts_whole_object_but_rejects_changed_total() {
    #[derive(Debug, Default)]
    struct Broken {
        calls: Mutex<Vec<(String, Option<String>)>>,
        changed_total: bool,
    }
    impl HttpTransport for Broken {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let mut calls = self.calls.lock().unwrap();
            calls.push((
                req.uri().path_and_query().unwrap().as_str().into(),
                req.headers()
                    .get("range")
                    .map(|h| h.to_str().unwrap().into()),
            ));
            let first = calls.len() == 1;
            let body: b2_sdk::transport::ResponseBody = if first {
                Box::pin(futures_util::stream::iter(vec![Err(TransportError::new(
                    "dropped",
                ))]))
            } else {
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from_static(
                    b"abc",
                ))]))
            };
            let length = if !first && self.changed_total {
                "4"
            } else {
                "3"
            };
            let response = Response::builder()
                .status(200)
                .header("content-length", length)
                .header("x-bz-file-id", "id")
                .body(body)
                .unwrap();
            Box::pin(async move { Ok(response) })
        }
    }
    for changed_total in [false, true] {
        let mock = Arc::new(Broken {
            calls: Mutex::new(Vec::new()),
            changed_total,
        });
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let mut reader = client
            .files()
            .download_content(
                &BucketName::new("bucket").unwrap(),
                "name",
                DownloadOptions::default(),
            )
            .await
            .unwrap();
        if changed_total {
            let err = reader.next().await.unwrap().unwrap_err();
            assert_eq!(err.kind(), b2_sdk::ErrorKind::StreamIo);
            assert!(
                std::error::Error::source(&err)
                    .unwrap()
                    .is::<b2_sdk::files::download::InvalidRangeResponse>()
            );
        } else {
            assert_eq!(
                reader.next().await.unwrap().unwrap(),
                Bytes::from_static(b"abc")
            );
        }
        assert!(reader.next().await.is_none());
        assert_eq!(
            mock.calls.lock().unwrap()[1],
            (
                "/b2api/v4/b2_download_file_by_id?fileId=id".into(),
                Some("bytes=0-".into())
            )
        );
    }
}

async fn bounded_range_resume(
    continuation_id: &'static str,
) -> (
    Result<Bytes, b2_sdk::Error>,
    b2_sdk::files::download::Verification,
) {
    #[derive(Debug)]
    struct Broken {
        calls: Mutex<Vec<(String, String)>>,
        continuation_id: &'static str,
    }
    impl HttpTransport for Broken {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let mut calls = self.calls.lock().unwrap();
            calls.push((
                req.uri().path_and_query().unwrap().as_str().into(),
                req.headers()["range"].to_str().unwrap().into(),
            ));
            let first = calls.len() == 1;
            let body: b2_sdk::transport::ResponseBody = if first {
                Box::pin(futures_util::stream::iter(vec![
                    Ok(Bytes::from_static(b"c")),
                    Err(TransportError::new("dropped")),
                ]))
            } else {
                let bytes = if self.continuation_id == "id" {
                    b"de"
                } else {
                    b"xy"
                };
                Box::pin(futures_util::stream::iter([Ok(Bytes::from_static(bytes))]))
            };
            let (length, range, id) = if first {
                ("3", "bytes 2-4/5", "id")
            } else {
                ("2", "bytes 3-4/5", self.continuation_id)
            };
            let response = Response::builder()
                .status(206)
                .header("content-length", length)
                .header("content-range", range)
                .header("x-bz-file-id", id)
                .body(body)
                .unwrap();
            Box::pin(async move { Ok(response) })
        }
    }
    let mock = Arc::new(Broken {
        calls: Mutex::new(Vec::new()),
        continuation_id,
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default().with_range(2, 3),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"c")
    );
    let continuation = reader
        .next()
        .await
        .expect("expected the continuation result");
    assert!(reader.next().await.is_none());
    assert_eq!(
        mock.calls.lock().unwrap().as_slice(),
        &[
            ("/file/bucket/name".into(), "bytes=2-4".into()),
            (
                "/b2api/v4/b2_download_file_by_id?fileId=id".into(),
                "bytes=3-4".into()
            )
        ]
    );
    (continuation, reader.verification())
}

#[tokio::test(start_paused = true)]
async fn bounded_range_resumes_from_next_unread_byte() {
    let (continuation, verification) = bounded_range_resume("id").await;
    assert_eq!(continuation.unwrap(), Bytes::from_static(b"de"));
    assert_eq!(
        verification,
        b2_sdk::files::download::Verification::Unavailable
    );
}

#[tokio::test(start_paused = true)]
async fn bounded_range_resume_rejects_mismatched_file_id() {
    const OTHER_VERSION: &str = "unexpected-resume-file-id";
    let (continuation, verification) = bounded_range_resume(OTHER_VERSION).await;
    let error = continuation.unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(!error.is_retryable());
    assert!(
        error
            .to_string()
            .contains("response file ID does not match request")
    );
    assert!(!format!("{error} {error:?}").contains(OTHER_VERSION));
    assert_eq!(
        verification,
        b2_sdk::files::download::Verification::Unavailable
    );
}

#[tokio::test(start_paused = true)]
async fn short_body_eof_resumes_by_id() {
    #[derive(Debug, Default)]
    struct Short(Mutex<Vec<(String, Option<String>)>>);
    impl HttpTransport for Short {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let mut calls = self.0.lock().unwrap();
            calls.push((
                req.uri().path_and_query().unwrap().as_str().into(),
                req.headers()
                    .get("range")
                    .map(|v| v.to_str().unwrap().into()),
            ));
            let first = calls.len() == 1;
            let body: b2_sdk::transport::ResponseBody = if first {
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from_static(
                    b"ab",
                ))]))
            } else {
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from_static(
                    b"c",
                ))]))
            };
            let response = if first {
                Response::builder()
                    .status(200)
                    .header("content-length", "3")
                    .header("x-bz-file-id", "id")
                    .body(body)
                    .unwrap()
            } else {
                Response::builder()
                    .status(206)
                    .header("content-length", "1")
                    .header("content-range", "bytes 2-2/3")
                    .body(body)
                    .unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
    }
    let mock = Arc::new(Short::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"abc");
    assert_eq!(
        mock.0.lock().unwrap()[1],
        (
            "/b2api/v4/b2_download_file_by_id?fileId=id".into(),
            Some("bytes=2-".into())
        )
    );
}

#[test]
fn range_docs_describe_past_end_behavior() {
    let source = include_str!("../src/files/download.rs");
    let range_docs = source
        .split("pub fn with_range(")
        .next()
        .unwrap()
        .rsplit("impl DownloadOptions")
        .next()
        .unwrap();
    let download_docs = source
        .split("pub async fn download_content(")
        .next()
        .unwrap()
        .rsplit("    /// Download")
        .next()
        .unwrap();
    for docs in [range_docs, download_docs] {
        assert!(docs.contains("416"), "missing HTTP 416 behavior");
        assert!(
            docs.contains("empty stream"),
            "missing empty stream behavior"
        );
        assert!(
            docs.contains("verification unavailable"),
            "missing verification outcome"
        );
    }
}

#[test]
fn range_options_docs_describe_negative_zero_offset() {
    let source = include_str!("../src/files/download.rs");
    let docs = source
        .split("pub fn with_range(")
        .next()
        .unwrap()
        .rsplit("impl DownloadOptions")
        .next()
        .unwrap();
    assert!(docs.contains("Download operations reject a negative offset with `InvalidConfig`"));
    assert!(docs.contains("including when the length is zero; this builder does not validate it."));
}

#[tokio::test]
async fn range_longer_than_remaining_is_clamped() {
    #[derive(Debug)]
    struct Clamped;
    impl HttpTransport for Clamped {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            assert_eq!(req.headers()["range"], "bytes=3-12");
            let body: b2_sdk::transport::ResponseBody =
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from_static(
                    b"de",
                ))]));
            Box::pin(async move {
                Ok(Response::builder()
                    .status(206)
                    .header("content-length", "2")
                    .header("content-range", "bytes 3-4/5")
                    .body(body)
                    .unwrap())
            })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Clamped)),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default().with_range(3, 10),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"de")
    );
    assert!(reader.next().await.is_none());
    assert_eq!(
        reader.verification(),
        b2_sdk::files::download::Verification::Unavailable
    );
}

#[tokio::test]
async fn dot_segments_preserve_the_requested_bucket_and_name() {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    for name in [".", "..", "../private-bucket/secret.txt", "a/./b", "a/../b"] {
        let reader = client
            .files()
            .download_content(
                &BucketName::new("public-assets").unwrap(),
                name,
                DownloadOptions::default(),
            )
            .await
            .unwrap();
        drop(reader);
        assert_eq!(
            mock.requests.lock().unwrap().last().unwrap().0,
            format!("/file/public-assets/{name}")
        );
    }
    assert_eq!(mock.requests.lock().unwrap().len(), 5);
}

#[derive(Debug)]
struct DownloadDenial {
    status: u16,
    body: Bytes,
    auth: Mutex<usize>,
    calls: Mutex<usize>,
}
impl HttpTransport for DownloadDenial {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let auth = request.uri().path().ends_with("b2_authorize_account");
        let response = if auth {
            *self.auth.lock().unwrap() += 1;
            Response::new(Bytes::copy_from_slice(include_bytes!(
                "../src/transport/fixtures/authorize_account_master.json"
            )))
        } else {
            *self.calls.lock().unwrap() += 1;
            Response::builder()
                .status(self.status)
                .body(self.body.clone())
                .unwrap()
        };
        Box::pin(async move { Ok(response) })
    }
    fn execute_stream(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>> {
        let future = self.execute(request);
        Box::pin(async move {
            tokio::task::yield_now().await;
            let (parts, body) = future.await?.into_parts();
            let stream: b2_sdk::transport::ResponseBody =
                Box::pin(futures_util::stream::once(async move { Ok(body) }));
            Ok(Response::from_parts(parts, stream))
        })
    }
}

#[tokio::test]
async fn download_401_refresh_is_bounded_and_selective() {
    for (code, expected_auth, expected_calls) in
        [("expired_auth_token", 2, 2), ("unauthorized", 1, 1)]
    {
        let mock = Arc::new(DownloadDenial {
            status: 401,
            body: Bytes::from(format!(
                r#"{{"status":401,"code":"{code}","message":"denied"}}"#
            )),
            auth: Mutex::new(0),
            calls: Mutex::new(0),
        });
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_millis(300),
            client.files().download_content(
                &BucketName::new("bucket").unwrap(),
                "name",
                DownloadOptions::default(),
            ),
        )
        .await
        .unwrap();
        let error = match result {
            Ok(_) => panic!("unauthorized succeeded"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Api);
        assert_eq!(error.status(), Some(401));
        assert_eq!(*mock.auth.lock().unwrap(), expected_auth);
        assert_eq!(*mock.calls.lock().unwrap(), expected_calls);
    }
}

#[tokio::test]
async fn download_error_body_limit_includes_exactly_64_kib() {
    for status in [401, 403] {
        for (length, expected_code) in [(65_536, Some("access_denied")), (65_537, None)] {
            let mut body = br#"{"code":"access_denied","message":"denied"}"#.to_vec();
            body.resize(length, b' ');
            let mock = Arc::new(DownloadDenial {
                status,
                body: body.into(),
                auth: Mutex::new(0),
                calls: Mutex::new(0),
            });
            let client = Client::new("id", "secret", ClientOptions::new().with_transport(mock))
                .await
                .unwrap();
            let error = client
                .files()
                .download_content(
                    &BucketName::new("bucket").unwrap(),
                    "name",
                    DownloadOptions::default(),
                )
                .await
                .err()
                .expect("the service denied the download");
            assert_eq!(error.status(), Some(status));
            assert_eq!(
                error.b2_code(),
                expected_code,
                "{status} with {length} bytes"
            );
        }
    }
}

#[test]
fn download_checksum_metadata_docs_describe_normalization() {
    let docs = include_str!("../src/files/download.rs");
    assert!(
        docs.contains("The `unverified:` prefix is removed and hexadecimal digits are lowercased")
    );
}

#[tokio::test]
async fn download_name_preserves_dot_segments_empty_segments_and_unicode() {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketName::new("public-assets").unwrap();
    for (name, encoded) in [
        ("a/../b", "a/../b"),
        ("./x", "./x"),
        ("a//b", "a//b"),
        ("a b/é", "a%20b/%C3%A9"),
    ] {
        let reader = client
            .files()
            .download_content(&bucket, name, DownloadOptions::default())
            .await
            .unwrap();
        drop(reader);
        assert_eq!(
            mock.requests.lock().unwrap().last().unwrap().0,
            format!("/file/public-assets/{encoded}")
        );
    }
}

#[tokio::test(start_paused = true)]
async fn unreadable_download_error_body_returns_transport_error_without_refreshing() {
    #[derive(Debug)]
    struct BrokenDenial {
        status: u16,
        authorizations: std::sync::atomic::AtomicUsize,
    }
    impl HttpTransport for BrokenDenial {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            assert!(request.uri().path().ends_with("b2_authorize_account"));
            self.authorizations
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                Ok(Response::new(Bytes::from_static(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }

        fn execute_stream(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let status = self.status;
            Box::pin(async move {
                let stream: b2_sdk::transport::ResponseBody = Box::pin(futures_util::stream::iter(
                    [Err(TransportError::new("synthetic body failure"))],
                ));
                Ok(Response::builder().status(status).body(stream).unwrap())
            })
        }
    }
    for (status, diagnostic) in [
        (401, "download authorization response failed"),
        (403, "download error response failed"),
    ] {
        let transport = Arc::new(BrokenDenial {
            status,
            authorizations: Default::default(),
        });
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(transport.clone()),
        )
        .await
        .unwrap();
        let error = client
            .files()
            .download_content(
                &BucketName::new("bucket").unwrap(),
                "file",
                DownloadOptions::default(),
            )
            .await
            .err()
            .expect("broken error body must fail");
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Transport);
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert_eq!(
            transport
                .authorizations
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }
}

#[tokio::test]
async fn downloads_reject_invalid_returned_ids_and_file_information() {
    #[derive(Debug)]
    struct Headers {
        mock: Mock,
        replacement: Option<(&'static str, http::HeaderValue)>,
    }
    impl HttpTransport for Headers {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.mock.execute(request)
        }
        fn execute_stream(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let result = self.mock.execute_stream(request);
            let replacement = self.replacement.clone();
            Box::pin(async move {
                let mut response = result.await?;
                if let Some((name, value)) = replacement {
                    response.headers_mut().insert(name, value);
                } else {
                    response.headers_mut().remove("x-bz-file-id");
                }
                Ok(response)
            })
        }
    }
    let bucket = BucketName::new("bucket").unwrap();
    for (header, diagnostic) in [
        (
            ("x-bz-file-id", http::HeaderValue::from_static("")),
            "invalid file ID",
        ),
        (
            ("x-bz-info-%zz", http::HeaderValue::from_static("value")),
            "invalid file-info header name",
        ),
        (
            ("x-bz-info-valid", http::HeaderValue::from_static("%zz")),
            "invalid file-info header value",
        ),
        (
            (
                "x-bz-info-valid",
                http::HeaderValue::from_bytes(&[0xff]).unwrap(),
            ),
            "invalid file-info header value",
        ),
    ] {
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(Arc::new(Headers {
                mock: Default::default(),
                replacement: Some(header),
            })),
        )
        .await
        .unwrap();
        let error = client
            .files()
            .download_content(&bucket, "name", DownloadOptions::default())
            .await
            .err()
            .expect("invalid provider metadata must fail");
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
        assert!(error.to_string().contains(diagnostic), "{error}");
    }
    for (replacement, diagnostic) in [
        (None, "download metadata has no file ID"),
        (
            Some(("x-bz-file-id", http::HeaderValue::from_static(""))),
            "invalid download metadata file ID",
        ),
    ] {
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(Arc::new(Headers {
                mock: Default::default(),
                replacement,
            })),
        )
        .await
        .unwrap();
        let error = client
            .files()
            .head_by_name(&bucket, "name", None)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
        assert!(error.to_string().contains(diagnostic), "{error}");
    }
}
