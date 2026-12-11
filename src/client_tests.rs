//! Tests for `foundation/transport-auth` (R1–R9).
//!
//! These are in-crate unit tests so they can drive the `transport::Simulator` (available under
//! `cfg(test)`) and the private construction helpers. The critical one is [`barrier`]'s coalesced
//! refresh test (R4).

use super::*;
use crate::error::ErrorKind;
use crate::transport::{BoxFuture, ScriptedFailure, Simulator, TransportError};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const MASTER: &str = include_str!("transport/fixtures/authorize_account_master.json");

#[test]
fn configurable_timeouts_reject_zero_and_custom_transport_conflicts() {
    use std::time::Duration;
    for options in [
        ClientOptions::new().connect_timeout(Duration::ZERO),
        ClientOptions::new().timeout_api(Duration::ZERO),
        ClientOptions::new().timeout_transfer(Duration::ZERO),
    ] {
        assert_eq!(
            options.build().unwrap_err().kind(),
            ErrorKind::InvalidConfig
        );
    }
    let transport = Arc::new(Canned::new((200, MASTER), (200, "{}")));
    for options in [
        ClientOptions::new()
            .with_transport(transport.clone())
            .connect_timeout(Duration::from_secs(1)),
        ClientOptions::new()
            .with_transport(transport.clone())
            .timeout_api(Duration::from_secs(1)),
        ClientOptions::new()
            .with_transport(transport.clone())
            .timeout_transfer(Duration::from_secs(1)),
    ] {
        let error = options.build().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        assert!(error.to_string().contains("custom transport"));
    }
}

#[cfg(feature = "reqwest-backend")]
#[tokio::test]
async fn built_in_client_uses_configured_connect_timeout() {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut hello = [0; 4096];
        assert!(peer.read(&mut hello).await.unwrap() > 0);
        tokio::time::sleep(Duration::from_secs(2)).await;
    });
    let result = tokio::time::timeout(
        Duration::from_millis(500),
        Client::new(
            "id",
            "key",
            ClientOptions::new()
                .with_api_base(format!("https://{address}"))
                .with_danger_accept_any_host()
                .retry_policy(RetryPolicy {
                    api_tries: 1,
                    ..Default::default()
                })
                .connect_timeout(Duration::from_millis(40))
                .timeout_api(Duration::from_secs(2)),
        ),
    )
    .await
    .expect("configured connect deadline must precede test deadline");
    assert_eq!(result.unwrap_err().kind(), ErrorKind::Transport);
    server.abort();
}

#[cfg(feature = "reqwest-backend")]
#[tokio::test]
async fn built_in_client_uses_configured_api_timeout() {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        assert!(peer.read(&mut request).await.unwrap() > 0);
        tokio::time::sleep(Duration::from_secs(2)).await;
    });
    let result = tokio::time::timeout(
        Duration::from_millis(500),
        Client::new(
            "id",
            "key",
            ClientOptions::new()
                .with_api_base(format!("http://{address}"))
                .with_danger_accept_any_host()
                .retry_policy(RetryPolicy {
                    api_tries: 1,
                    ..Default::default()
                })
                .connect_timeout(Duration::from_secs(2))
                .timeout_api(Duration::from_millis(40)),
        ),
    )
    .await
    .expect("configured API deadline must precede test deadline");
    assert_eq!(result.unwrap_err().kind(), ErrorKind::Timeout);
    server.abort();
}

#[cfg(all(feature = "reqwest-backend", feature = "unstable-data-plane"))]
#[tokio::test]
async fn client_options_transfer_timeout_reaches_builtin_transport() {
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut auth, _) = listener.accept().await.unwrap();
        let mut bytes = [0u8; 4096];
        assert!(auth.read(&mut bytes).await.unwrap() > 0);
        let base = format!("http://{address}");
        let authorization = MASTER
            .replace("https://api000.backblazeb2.com", &base)
            .replace("https://f000.backblazeb2.com", &base)
            .replace("https://s3.us-west-000.backblazeb2.com", &base);
        auth.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                authorization.len(),
                authorization
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let (mut download, _) = listener.accept().await.unwrap();
        assert!(download.read(&mut bytes).await.unwrap() > 0);
        download
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\na")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
    });
    let client = Client::new(
        "id",
        "key",
        ClientOptions::new()
            .with_api_base(format!("http://{address}"))
            .with_danger_accept_any_host()
            .timeout_transfer(Duration::from_millis(30)),
    )
    .await
    .unwrap();
    let mut body = client
        .download_response(
            Method::GET,
            "/file/bucket/name",
            None,
            None,
            &AtomicBool::new(false),
        )
        .await
        .unwrap()
        .into_body();
    assert_eq!(
        body.next().await.unwrap().unwrap(),
        Bytes::from_static(b"a")
    );
    let error = tokio::time::timeout(Duration::from_millis(300), body.next())
        .await
        .expect("configured timeout must fire before the outer bound")
        .unwrap()
        .unwrap_err();
    assert_eq!(Error::from(error).kind(), ErrorKind::Timeout);
    server.abort();
}
const SINGLE: &str = include_str!("../tests/fixtures/v4/authorize_account_single_bucket.json");
const MULTI: &str = include_str!("../tests/fixtures/v4/authorize_account_multi_bucket.json");
const DELETED: &str = include_str!("../tests/fixtures/v4/authorize_account_deleted_bucket.json");

const API_BASE_WITH_USERINFO: &str = "https://test-key-id:test-app-key@api.backblazeb2.com";

fn assert_api_base_debug_redacted(debug: &str) {
    assert!(
        !debug.contains("test-key-id"),
        "Debug retained the URL username"
    );
    assert!(
        !debug.contains("test-app-key"),
        "Debug retained the URL password"
    );
    assert!(debug.contains("https://[REDACTED]@api.backblazeb2.com"));
}

#[test]
fn basic_auth_encoder_matches_rfc4648_vectors_and_preserves_high_bits() {
    for (input, expected) in [
        (&b""[..], ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foobar", "Zm9vYmFy"),
        (&[0xfb, 0xff, 0xff], "+///"),
    ] {
        assert_eq!(base64_encode(input), expected);
    }
}

#[test]
fn client_options_debug_redacts_api_base_userinfo() {
    let options = ClientOptions::new().with_api_base(API_BASE_WITH_USERINFO);
    assert_api_base_debug_redacted(&format!("{options:?}"));
}

#[test]
fn client_options_debug_redacts_api_base_query_credentials() {
    let options = ClientOptions::new().with_api_base(
        "https://api.backblazeb2.com?applicationKey=APPKEY_CANARY&%73igningSecret=SIGNING_CANARY&fileId=public-id",
    );
    let debug = format!("{options:?}");
    assert!(
        !debug.contains("APPKEY_CANARY"),
        "Debug retained an application key"
    );
    assert!(
        !debug.contains("SIGNING_CANARY"),
        "Debug retained a signing secret"
    );
    assert!(
        debug.contains("applicationKey=[REDACTED]&%73igningSecret=[REDACTED]&fileId=public-id")
    );
}

#[tokio::test]
async fn client_inner_debug_redacts_api_base_userinfo() {
    let options =
        ClientOptions::new().with_transport(Arc::new(Canned::new((200, MASTER), (200, "{}"))));
    let mut client = Client::new("test-id", "test-secret", options)
        .await
        .unwrap();
    assert_eq!(format!("{client:?}"), "Client { .. }");
    // Public construction rejects userinfo. Set the private field to exercise its formatter.
    let inner = Arc::get_mut(&mut client.inner).unwrap();
    inner.api_base = API_BASE_WITH_USERINFO.to_owned();
    assert_api_base_debug_redacted(&format!("{inner:?}"));
}

#[tokio::test]
async fn fresh_clients_have_distinct_retry_delays() {
    let mut delays = Vec::new();
    for _ in 0..2 {
        let client = Client::new(
            "test-id",
            "test-secret",
            ClientOptions::new().with_transport(Arc::new(Canned::new((200, MASTER), (200, "{}")))),
        )
        .await
        .unwrap();
        let mut jitter = crate::retry::policy::Jitter::new(client.inner.next_seed());
        let policy = RetryPolicy {
            base: Duration::from_secs(1_000_000),
            cap: Duration::from_secs(2_000_000),
            ..RetryPolicy::default()
        };
        delays.push(policy.jittered(policy.backoff(1), jitter.next_unit()));
    }
    assert_ne!(delays[0], delays[1]);
}

#[tokio::test]
async fn cloned_clients_assign_distinct_retry_seeds() {
    let transport = Canned::new((200, MASTER), (200, "{}"));
    let client = Client::new(
        "test-id",
        "test-secret",
        ClientOptions::new().with_transport(Arc::new(transport)),
    )
    .await
    .unwrap();
    let clone = client.clone();
    assert_ne!(client.inner.next_seed(), clone.inner.next_seed());
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn full_upload_url_cache_accepts_replacements_but_no_new_buckets() {
    use crate::types::{BucketId, upload::UploadUrlResponse};

    let transport = Canned::new((200, MASTER), (200, "{}"));
    let client = Client::new(
        "test-id",
        "test-secret",
        ClientOptions::new().with_transport(Arc::new(transport)),
    )
    .await
    .unwrap();
    let mut endpoint: UploadUrlResponse =
        serde_json::from_str(include_str!("../tests/fixtures/v4/upload_url.json")).unwrap();
    for n in 0..=64 {
        let bucket = BucketId::new(format!("bucket-{n}")).unwrap();
        endpoint.bucket_id = bucket.clone();
        client.return_upload_url(&bucket, endpoint.clone());
    }
    assert!(
        client
            .take_upload_url(&BucketId::new("bucket-64").unwrap())
            .is_none()
    );
    let last = BucketId::new("bucket-63").unwrap();
    let cached = client
        .take_upload_url(&last)
        .expect("the 64th bucket must be cached");
    // Restore the entry so the replacement still runs against a full pool.
    client.return_upload_url(&last, cached);
    let first = BucketId::new("bucket-0").unwrap();
    endpoint.bucket_id = first.clone();
    endpoint.upload_url = "https://example.invalid/replacement".into();
    client.return_upload_url(&first, endpoint);
    assert_eq!(
        client.take_upload_url(&first).unwrap().upload_url,
        "https://example.invalid/replacement"
    );
}

// --- test transports -------------------------------------------------------

/// A transport with fixed authorize and API responses, counting every call.
#[derive(Debug)]
struct Canned {
    authorize: (u16, Bytes),
    api: (u16, Bytes),
    calls: Arc<AtomicUsize>,
}

impl Canned {
    fn new(authorize: (u16, &str), api: (u16, &str)) -> Self {
        Self {
            authorize: (authorize.0, Bytes::copy_from_slice(authorize.1.as_bytes())),
            api: (api.0, Bytes::copy_from_slice(api.1.as_bytes())),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl HttpTransport for Canned {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let (status, body) = if request.uri().path().ends_with("b2_authorize_account") {
            self.authorize.clone()
        } else {
            self.api.clone()
        };
        Box::pin(async move { Ok(reply(status, body)) })
    }

    fn execute_stream(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<crate::transport::ResponseBody>, TransportError>> {
        Box::pin(async move {
            Ok(self.execute(request).await?.map(|body| {
                Box::pin(futures_util::stream::once(async { Ok(body) }))
                    as crate::transport::ResponseBody
            }))
        })
    }
}

/// Always fails the exchange (connect-level failure).
#[derive(Debug)]
struct FailTransport;

impl HttpTransport for FailTransport {
    fn execute(
        &self,
        _request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async { Err(TransportError::new("connection refused")) })
    }
}

/// Wraps the simulator but adds a fixed delay to every exchange (R9).
#[derive(Debug)]
struct SlowTransport {
    inner: Simulator,
    delay: Duration,
}

impl HttpTransport for SlowTransport {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let inner = self.inner.clone();
        let delay = self.delay;
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            inner.execute(request).await
        })
    }
}

/// Gates the first `gate_n` `b2_list_buckets` calls behind a barrier, then returns an expired-token
/// 401; later calls (the retries) and every authorize pass through to the inner simulator. This
/// guarantees all `gate_n` operations capture the same generation and receive their 401 before any
/// refresh runs, so the test truly exercises coalescing (R4).
#[derive(Debug)]
struct BarrierTransport {
    inner: Simulator,
    barrier: tokio::sync::Barrier,
    seen: AtomicUsize,
    gate_n: usize,
}

impl HttpTransport for BarrierTransport {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        if request.uri().path().ends_with("b2_list_buckets") {
            let idx = self.seen.fetch_add(1, Ordering::SeqCst);
            if idx < self.gate_n {
                return Box::pin(async move {
                    self.barrier.wait().await;
                    Ok(reply(401, expired_401_body()))
                });
            }
        }
        self.inner.execute(request)
    }
}

// --- helpers ---------------------------------------------------------------

fn reply(status: u16, body: Bytes) -> Response<Bytes> {
    let mut r = Response::new(body);
    *r.status_mut() = StatusCode::from_u16(status).unwrap();
    r
}

fn expired_401_body() -> Bytes {
    Bytes::from_static(br#"{"status":401,"code":"expired_auth_token","message":"token expired"}"#)
}

/// An authorize body with the given endpoints and token (strict-valid unless the caller injects a
/// bad host).
fn auth_json(api_url: &str, download_url: &str, token: &str) -> String {
    serde_json::json!({
        "accountId": "0123456789ab",
        "authorizationToken": token,
        "applicationKeyExpirationTimestamp": null,
        "apiInfo": {"storageApi": {
            "apiUrl": api_url,
            "downloadUrl": download_url,
            "s3ApiUrl": "https://s3.us-west-000.backblazeb2.com",
            "recommendedPartSize": 100000000,
            "absoluteMinimumPartSize": 5000000,
            "allowed": {"buckets": null, "capabilities": ["listBuckets"], "namePrefix": null}
        }}
    })
    .to_string()
}

/// A client wired to `sim` with host validation relaxed for the simulator's URLs.
async fn sim_client(sim: &Simulator, key: &str) -> Client {
    let transport: Arc<dyn HttpTransport> = Arc::new(sim.clone());
    Client::new(
        "000000000000000000000000",
        key,
        ClientOptions::new()
            .with_transport(transport)
            .with_danger_accept_any_host(),
    )
    .await
    .expect("construct client")
}

fn empty_body() -> Bytes {
    Bytes::from_static(b"{}")
}

// --- R1: authorize parses the v4 fixtures ----------------------------------

async fn session_from_fixture(fixture: &str) -> Arc<AuthSession> {
    // Fixtures carry real backblazeb2.com URLs, so strict validation applies (no danger override).
    let transport: Arc<dyn HttpTransport> = Arc::new(Canned::new((200, fixture), (200, "{}")));
    let client = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new().with_transport(transport),
    )
    .await
    .expect("authorize should parse the fixture");
    client.inner.current().0
}

#[tokio::test]
async fn r1_authorize_parses_master_key() {
    let s = session_from_fixture(MASTER).await;
    assert_eq!(s.account_id.as_str(), "0123456789ab");
    assert_eq!(s.api_url, "https://api000.backblazeb2.com");
    assert!(s.allowed.buckets.is_none(), "master key: buckets null");
    assert!(s.allowed.name_prefix.is_none(), "master key: prefix null");
    assert_eq!(s.recommended_part_size, 100_000_000);
}

#[tokio::test]
async fn r1_authorize_parses_single_bucket_key() {
    let s = session_from_fixture(SINGLE).await;
    let buckets = s.allowed.buckets.as_ref().unwrap();
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0].name.as_deref(), Some("example-bucket"));
    assert_eq!(s.allowed.name_prefix.as_deref(), Some("photos/"));
}

#[tokio::test]
async fn r1_authorize_parses_multi_bucket_key() {
    let s = session_from_fixture(MULTI).await;
    assert_eq!(s.allowed.buckets.as_ref().unwrap().len(), 2);
}

#[tokio::test]
async fn r1_authorize_parses_deleted_bucket_name_null() {
    let s = session_from_fixture(DELETED).await;
    let buckets = s.allowed.buckets.as_ref().unwrap();
    assert_eq!(buckets.len(), 1);
    assert!(buckets[0].name.is_none(), "deleted bucket has name: null");
}

// --- R2: every public async method's future is Send ------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r2_public_methods_are_send() {
    // Each `tokio::spawn` requires a `Send` future; this fails to compile if any does not hold.
    let sim = Simulator::new();
    let client = sim_client(&sim, "app-key").await;

    let a = client.clone();
    tokio::spawn(async move {
        let _ = a.post_json("b2_list_buckets", empty_body()).await;
    })
    .await
    .unwrap();

    let b = client.clone();
    tokio::spawn(async move {
        let _ = b.account_id();
    })
    .await
    .unwrap();

    // `Client::new`'s future is also Send.
    let transport: Arc<dyn HttpTransport> = Arc::new(sim.clone());
    tokio::spawn(async move {
        let _ = Client::new(
            "000000000000000000000000",
            "app-key",
            ClientOptions::new()
                .with_transport(transport)
                .with_danger_accept_any_host(),
        )
        .await;
    })
    .await
    .unwrap();
}

// --- R3: a cloned client shares the session (no second authorize) -----------

#[tokio::test]
async fn r3_clone_shares_session() {
    let sim = Simulator::new();
    sim.seed("bucket-a");
    let client = sim_client(&sim, "app-key").await;
    let clone = client.clone();

    client
        .post_json("b2_list_buckets", empty_body())
        .await
        .unwrap();
    clone
        .post_json("b2_list_buckets", empty_body())
        .await
        .unwrap();

    assert_eq!(
        sim.calls()
            .get("b2_authorize_account")
            .copied()
            .unwrap_or(0),
        1,
        "only construction authorizes; the clone reuses the shared session"
    );
}

// --- R4: the coalesced single-refresh 401 gate -----------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r4_barrier_16_concurrent_401s_coalesce_to_one_refresh() {
    const N: usize = 16;
    let inner = Simulator::new();
    inner.seed("bucket-a");
    let transport: Arc<dyn HttpTransport> = Arc::new(BarrierTransport {
        inner: inner.clone(),
        barrier: tokio::sync::Barrier::new(N),
        seen: AtomicUsize::new(0),
        gate_n: N,
    });
    let client = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();

    let mut handles = Vec::new();
    for _ in 0..N {
        let c = client.clone();
        handles.push(tokio::spawn(async move {
            c.post_json("b2_list_buckets", empty_body()).await
        }));
    }

    let mut ok = 0;
    for h in handles {
        let resp = h.await.unwrap().expect("each op retries to success");
        assert_eq!(resp.status(), StatusCode::OK);
        ok += 1;
    }
    assert_eq!(ok, N, "all 16 operations succeed after the retry");

    // 1 authorize at construction + exactly 1 coalesced refresh = 2. More than 2 is a refresh storm.
    assert_eq!(
        inner
            .calls()
            .get("b2_authorize_account")
            .copied()
            .unwrap_or(0),
        2,
        "exactly one refresh across 16 concurrent 401s"
    );
}

#[tokio::test]
async fn r4_second_consecutive_401_is_err() {
    // Fail the first two list_buckets calls: the first attempt and the post-refresh retry.
    let sim = Simulator::new().with_failures(vec![
        ScriptedFailure::new("b2_list_buckets", 1, 401, "expired_auth_token", "expired"),
        ScriptedFailure::new("b2_list_buckets", 2, 401, "expired_auth_token", "expired"),
    ]);
    sim.seed("bucket-a");
    let client = sim_client(&sim, "app-key").await;

    let err = client
        .post_json("b2_list_buckets", empty_body())
        .await
        .expect_err("a second consecutive 401 is an error");
    assert_eq!(err.kind(), ErrorKind::Api, "got {err:?}");
    assert_eq!(
        sim.calls()
            .get("b2_authorize_account")
            .copied()
            .unwrap_or(0),
        2,
        "exactly one refresh was attempted before giving up"
    );
}

#[tokio::test]
async fn r4_access_denied_401_does_not_reauthorize() {
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_list_buckets",
        1,
        401,
        "access_denied",
        "governance refusal",
    )]);
    sim.seed("bucket-a");
    let client = sim_client(&sim, "app-key").await;

    let resp = client
        .post_json("b2_list_buckets", empty_body())
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "the error is surfaced"
    );
    assert_eq!(
        super::b2_code(resp.body()).as_deref(),
        Some("access_denied")
    );
    assert_eq!(
        sim.calls()
            .get("b2_authorize_account")
            .copied()
            .unwrap_or(0),
        1,
        "a permission refusal triggers no re-authorize"
    );
}

#[tokio::test]
async fn r4_authorize_itself_401_is_not_relogged() {
    // Every list_buckets returns 401 expired, and the refresh authorize returns 401 too.
    let sim = Simulator::new().with_failures(vec![
        ScriptedFailure::new("b2_list_buckets", 1, 401, "expired_auth_token", "expired"),
        ScriptedFailure::new(
            "b2_authorize_account",
            2,
            401,
            "expired_auth_token",
            "expired",
        ),
    ]);
    sim.seed("bucket-a");
    let client = sim_client(&sim, "app-key").await;

    let err = client
        .post_json("b2_list_buckets", empty_body())
        .await
        .expect_err("a 401 from authorize surfaces, never a recursive relogin");
    assert_eq!(err.kind(), ErrorKind::Api, "got {err:?}");
    // construction authorize (1) + the one refresh attempt that 401'd (2); never a third.
    assert_eq!(
        sim.calls()
            .get("b2_authorize_account")
            .copied()
            .unwrap_or(0),
        2
    );
}

// --- R5: credentials never leak --------------------------------------------

#[tokio::test(start_paused = true)]
async fn r5_secret_canary_no_leak_in_errors_or_debug() {
    const KEY: &str = "KEYMARKER_do_not_leak";
    const TOKEN: &str = "TOKENMARKER_do_not_leak";
    let mut sink = String::new();

    // 1. A successful client holding the secret key, then an Auth error from a persistent 401.
    let canned: Arc<dyn HttpTransport> = Arc::new(Canned::new(
        (
            200,
            &auth_json(
                "https://api000.backblazeb2.com",
                "https://f000.backblazeb2.com",
                TOKEN,
            ),
        ),
        (
            401,
            r#"{"status":401,"code":"expired_auth_token","message":"x"}"#,
        ),
    ));
    let client = Client::new(
        "000000000000000000000000",
        KEY,
        ClientOptions::new().with_transport(canned),
    )
    .await
    .unwrap();
    let auth_err = client
        .post_json("b2_list_buckets", empty_body())
        .await
        .unwrap_err();
    sink.push_str(&format!("{auth_err} {auth_err:?}"));
    // SDK-owned types that hold the token or key: their Debug must redact. (The injected test
    // transport's own Debug can echo its canned body; that is a test artifact, not the SDK, so the
    // whole-`Client` Debug is checked below against a simulator whose token carries no marker.)
    sink.push_str(&format!("{:?}", client.inner.current().0)); // AuthSession Debug
    sink.push_str(&format!(
        "{:?}",
        to_stored(&client.inner.credentials, &client.inner.current().0)
    ));
    sink.push_str(&format!("{:?}", client.inner.credentials));
    sink.push_str(&format!(
        "{:?} {}",
        Secret::new(KEY.to_owned()),
        Secret::new(KEY.to_owned())
    ));

    // The real `Client` Debug (with a simulator backend) must not expose the live token.
    let sim = Simulator::new();
    let sim_client = sim_client(&sim, KEY).await;
    let sim_debug = format!("{sim_client:?}");
    assert_eq!(
        sim_debug.matches("simulator-token").count(),
        0,
        "Client Debug leaked the token"
    );
    sink.push_str(&sim_debug);

    // 2. Transport error at construction (key present in credentials, never in the error).
    let fail: Arc<dyn HttpTransport> = Arc::new(FailTransport);
    let e = Client::new(
        "000000000000000000000000",
        KEY,
        ClientOptions::new().with_transport(fail),
    )
    .await
    .unwrap_err();
    sink.push_str(&format!("{e} {e:?}"));

    // 3. Host-validation error (bad apiUrl) with the token marker in the body.
    let bad: Arc<dyn HttpTransport> = Arc::new(Canned::new(
        (
            200,
            &auth_json(
                "http://api000.backblazeb2.com",
                "https://f000.backblazeb2.com",
                TOKEN,
            ),
        ),
        (200, "{}"),
    ));
    let e = Client::new(
        "000000000000000000000000",
        KEY,
        ClientOptions::new().with_transport(bad),
    )
    .await
    .unwrap_err();
    sink.push_str(&format!("{e} {e:?}"));

    // 4. InvalidConfig (CR/LF suffix) and a serialization error.
    let e = Client::new(
        "000000000000000000000000",
        KEY,
        ClientOptions::new()
            .with_user_agent_suffix("app/1.0\r\nX-Evil: 1")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap_err();
    sink.push_str(&format!("{e} {e:?}"));
    let garbage: Arc<dyn HttpTransport> = Arc::new(Canned::new((200, "not json"), (200, "{}")));
    let e = Client::new(
        "000000000000000000000000",
        KEY,
        ClientOptions::new().with_transport(garbage),
    )
    .await
    .unwrap_err();
    sink.push_str(&format!("{e} {e:?}"));

    assert_eq!(
        sink.matches(KEY).count(),
        0,
        "application key leaked into output"
    );
    assert_eq!(
        sink.matches(TOKEN).count(),
        0,
        "authorization token leaked into output"
    );
}

// --- R6: host validation is a token-exfiltration boundary ------------------

#[tokio::test]
async fn r6_rejects_bad_hosts_and_redirects_without_token_leak() {
    const TOKEN: &str = "TOKENMARKER_never_sent";

    // Cases 1-3: an adopted apiUrl that is http, carries userinfo, or is a look-alike host.
    for api_url in [
        "http://api000.backblazeb2.com",
        "https://user:pass@api000.backblazeb2.com",
        "https://backblazeb2.com.attacker.tld",
    ] {
        let body = auth_json(api_url, "https://f000.backblazeb2.com", TOKEN);
        let transport = Arc::new(Canned::new((200, &body), (200, "{}")));
        let calls = transport.calls.clone();
        let t: Arc<dyn HttpTransport> = transport;
        let err = Client::new(
            "000000000000000000000000",
            "app-key",
            ClientOptions::new().with_transport(t),
        )
        .await
        .unwrap_err();
        assert!(
            err.kind() == ErrorKind::InvalidUrlHost,
            "{api_url} -> {err:?}"
        );
        assert!(
            !format!("{err} {err:?}").contains(TOKEN),
            "token leaked for {api_url}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "no request beyond authorize for {api_url}"
        );
    }

    // Case 4: a 302 redirect from authorize is not followed; the body is never parsed.
    let transport = Arc::new(Canned::new((302, ""), (200, "{}")));
    let calls = transport.calls.clone();
    let t: Arc<dyn HttpTransport> = transport;
    let err = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new().with_transport(t),
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Api, "302 -> {err:?}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a redirect is not followed"
    );
}

// --- R7: User-Agent (also covered by src/transport/user_agent.rs tests) -----

#[tokio::test]
async fn r7_crlf_user_agent_suffix_is_rejected() {
    let sim = Simulator::new();
    let transport: Arc<dyn HttpTransport> = Arc::new(sim.clone());
    let err = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_danger_accept_any_host()
            .with_user_agent_suffix("app/1.0\r\nX-Evil: 1"),
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidConfig, "got {err:?}");
    // The rejection happens before any network call.
    assert!(sim.calls().is_empty());
}

// --- R8: session store -----------------------------------------------------

#[tokio::test]
async fn r8_file_store_round_trip_skips_authorize() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("session.json");
    let store: Arc<dyn SessionStore> = Arc::new(crate::auth::FileStore::new(&path));

    // First client authorizes against sim1 and persists the session.
    let sim1 = Simulator::new();
    let t1: Arc<dyn HttpTransport> = Arc::new(sim1.clone());
    let _c1 = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new()
            .with_transport(t1)
            .with_danger_accept_any_host()
            .with_session_store(store.clone()),
    )
    .await
    .unwrap();
    assert_eq!(
        sim1.calls()
            .get("b2_authorize_account")
            .copied()
            .unwrap_or(0),
        1
    );

    // On Unix the file and its parent are private.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    // Second client, fresh simulator, same store: it reuses the cached session, no authorize.
    let sim2 = Simulator::new();
    sim2.seed("bucket-a");
    let t2: Arc<dyn HttpTransport> = Arc::new(sim2.clone());
    let c2 = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new()
            .with_transport(t2)
            .with_danger_accept_any_host()
            .with_session_store(store),
    )
    .await
    .unwrap();
    assert_eq!(
        sim2.calls()
            .get("b2_authorize_account")
            .copied()
            .unwrap_or(0),
        0,
        "cached session reused: no authorize on reconstruct"
    );
    // And the reused token works against the second simulator.
    let resp = c2.post_json("b2_list_buckets", empty_body()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn r8_corrupt_file_reauthorizes_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let path = dir.path().join("session.json");
    std::fs::write(&path, b"}{ this is not valid json").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let store: Arc<dyn SessionStore> = Arc::new(crate::auth::FileStore::new(&path));

    let sim = Simulator::new();
    let t: Arc<dyn HttpTransport> = Arc::new(sim.clone());
    let _c = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new()
            .with_transport(t)
            .with_danger_accept_any_host()
            .with_session_store(store),
    )
    .await
    .unwrap();
    assert_eq!(
        sim.calls()
            .get("b2_authorize_account")
            .copied()
            .unwrap_or(0),
        1,
        "a corrupt cache file is a miss, so construction authorizes"
    );
}

#[tokio::test]
async fn r8_oversized_file_is_a_cache_miss() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let path = dir.path().join("session.json");
    std::fs::write(&path, vec![b'x'; (1 << 20) + 1]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let store = crate::auth::FileStore::new(&path);
    assert!(
        matches!(
            store.load("000000000000000000000000"),
            Err(crate::auth::SessionStoreError::Invalid(_))
        ),
        "a file over 1 MiB is treated as corrupt"
    );
}

// --- R9: timeouts ----------------------------------------------------------

#[tokio::test]
async fn r9_no_client_timeout_lets_a_slow_transfer_finish() {
    let sim = Simulator::new();
    sim.seed("bucket-a");
    let transport: Arc<dyn HttpTransport> = Arc::new(SlowTransport {
        inner: sim.clone(),
        delay: Duration::from_millis(120),
    });
    let client = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    // No client-level total timeout aborts this, even though each exchange is slow.
    let resp = client
        .post_json("b2_list_buckets", empty_body())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn r9_caller_deadline_cancels() {
    let sim = Simulator::new();
    sim.seed("bucket-a");
    let transport: Arc<dyn HttpTransport> = Arc::new(SlowTransport {
        inner: sim.clone(),
        delay: Duration::from_millis(200),
    });
    let client = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let out = tokio::time::timeout(
        Duration::from_millis(20),
        client.post_json("b2_list_buckets", empty_body()),
    )
    .await;
    assert!(out.is_err(), "the caller's deadline cancels the operation");
}

// --- errors-retries R3: classification + re-auth over the B2 error-code table ----

/// A B2 error body with `status` and an optional `code`.
fn error_body(status: u16, code: Option<&str>) -> Bytes {
    match code {
        Some(c) => Bytes::from(format!(
            r#"{{"status":{status},"code":"{c}","message":"x"}}"#
        )),
        None => Bytes::from(format!(r#"{{"status":{status},"message":"x"}}"#)),
    }
}

#[test]
fn r3_error_code_table_classifies_retry_and_reauth() {
    // (status, code, is_retryable, reauth-when-401)
    let rows: &[(u16, Option<&str>, bool, bool)] = &[
        (408, None, true, false),
        (429, Some("too_many_requests"), true, false),
        (500, None, true, false),
        (502, None, true, false),
        (503, Some("service_unavailable"), true, false),
        (504, None, true, false),
        (400, Some("bad_request"), false, false),
        (403, Some("cap_exceeded"), false, false),
        (404, Some("not_found"), false, false),
        (401, None, false, false),
        (401, Some("expired_auth_token"), false, true),
        (401, Some("bad_auth_token"), false, true),
        (401, Some("unauthorized"), false, false),
        (401, Some("access_denied"), false, false),
    ];
    for (status, code, retryable, reauth) in rows {
        let response = reply(*status, error_body(*status, *code));
        let err = Error::from_api_response(&response);
        assert_eq!(err.status(), Some(*status));
        assert_eq!(
            err.is_retryable(),
            *retryable,
            "is_retryable for {status} {code:?}"
        );
        if *status == 401 {
            assert_eq!(
                super::should_reauth(&response),
                *reauth,
                "re-auth outcome for {status} {code:?}"
            );
        }
    }
    // The non-API permanent classifications from R3.
    assert!(!Error::checksum_mismatch("sha1 differs").is_retryable());
    assert!(!Error::invalid_url_host("look-alike host").is_retryable());
}

// --- errors-retries wiring: transient retry wraps the auth gate, not re-login ----

#[tokio::test(start_paused = true)]
async fn send_api_retries_a_transient_503_then_succeeds() {
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_list_buckets",
        1,
        503,
        "service_unavailable",
        "busy",
    )]);
    sim.seed("bucket-a");
    let client = sim_client(&sim, "app-key").await;

    // Time is paused, so the executor's ~1s backoff advances virtually and the test is instant.
    let resp = client
        .send_api("b2_list_buckets", empty_body())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        sim.calls().get("b2_list_buckets").copied().unwrap_or(0),
        2,
        "one 503 then a successful transient retry"
    );
    assert_eq!(
        sim.calls()
            .get("b2_authorize_account")
            .copied()
            .unwrap_or(0),
        1,
        "a transient 503 is retried by the executor, never re-authorized"
    );
}

// keys-crud R1: account-wide and single-bucket keys require the v3 create endpoint.
#[tokio::test]
async fn keys_create_uses_v3_and_preserves_v4_for_other_calls() {
    #[derive(Debug)]
    struct Paths(std::sync::Mutex<Vec<String>>);
    impl HttpTransport for Paths {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let path = request.uri().path().to_owned();
            self.0.lock().unwrap().push(path.clone());
            let body = if path.ends_with("b2_authorize_account") {
                Bytes::copy_from_slice(MASTER.as_bytes())
            } else {
                empty_body()
            };
            Box::pin(async move { Ok(reply(200, body)) })
        }
    }
    let paths = Arc::new(Paths(std::sync::Mutex::new(Vec::new())));
    let client = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new().with_transport(paths.clone()),
    )
    .await
    .unwrap();
    client
        .send_api_versioned(3, "b2_create_key", empty_body())
        .await
        .unwrap();
    client.send_api("b2_list_keys", empty_body()).await.unwrap();
    let seen = paths.0.lock().unwrap();
    assert_eq!(seen[1], "/b2api/v3/b2_create_key");
    assert_eq!(seen[2], "/b2api/v4/b2_list_keys");
}

#[tokio::test]
async fn persistence_warning_queue_bounds_memory_and_reports_overflow() {
    let client = sim_client(&Simulator::new(), "app-key").await;
    for number in 0..65 {
        record_persistence_warning(
            &client.inner.persistence_warnings,
            if number % 2 == 0 {
                PersistenceOperation::Clear
            } else {
                PersistenceOperation::Save
            },
            Error::new(ErrorKind::SessionStore, format!("warning-{number}")),
        );
    }
    let report = client.take_persistence_warnings();
    assert_eq!(report.warnings.len(), 64);
    assert_eq!(report.dropped, 1);
    for (number, warning) in report.warnings.iter().enumerate() {
        assert_eq!(
            warning.error.to_string(),
            format!("session store error: warning-{number}")
        );
        assert_eq!(
            warning.operation,
            if number % 2 == 0 {
                PersistenceOperation::Clear
            } else {
                PersistenceOperation::Save
            }
        );
    }
    let empty = client.take_persistence_warnings();
    assert!(empty.warnings.is_empty());
    assert_eq!(empty.dropped, 0);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_refresh_store_failures_coalesce_and_stale_cache_recovers() {
    use crate::auth::FileStore;
    use std::os::unix::fs::PermissionsExt;
    const N: usize = 16;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.path().join("session.json");
    let store = Arc::new(FileStore::new(&path));
    let sim = Simulator::new();
    let transport: Arc<dyn HttpTransport> = Arc::new(BarrierTransport {
        inner: sim.clone(),
        barrier: tokio::sync::Barrier::new(N),
        seen: AtomicUsize::new(0),
        gate_n: N,
    });
    let client = Client::new(
        "synthetic-id",
        "app-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(store.clone()),
    )
    .await
    .unwrap();
    let stale = std::fs::read(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut tasks = Vec::new();
    for _ in 0..N {
        let client = client.clone();
        tasks.push(tokio::spawn(async move {
            client.post_json("b2_list_buckets", empty_body()).await
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap().status(), StatusCode::OK);
    }
    assert_eq!(sim.calls().get("b2_authorize_account"), Some(&2));
    let report = client.take_persistence_warnings();
    assert_eq!(
        report
            .warnings
            .iter()
            .map(|w| w.operation)
            .collect::<Vec<_>>(),
        [PersistenceOperation::Clear, PersistenceOperation::Save]
    );
    assert_eq!(report.dropped, 0);
    assert_eq!(std::fs::read(&path).unwrap(), stale);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let restarted_sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_list_buckets",
        1,
        401,
        "expired_auth_token",
        "expired",
    )]);
    let restarted = Client::new(
        "synthetic-id",
        "app-key",
        ClientOptions::new()
            .with_transport(Arc::new(restarted_sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(store),
    )
    .await
    .unwrap();
    assert!(
        !restarted_sim.calls().contains_key("b2_authorize_account"),
        "restart first adopts the unchanged cache"
    );
    assert_eq!(
        restarted
            .post_json("b2_list_buckets", empty_body())
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        restarted_sim.calls().get("b2_authorize_account"),
        Some(&1),
        "expired cache forces a fresh authorization"
    );
    assert!(restarted.take_persistence_warnings().warnings.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn coalesced_refresh_failures_produce_one_warning_per_step() {
    #[derive(Debug, Default)]
    struct FailingRefreshStore {
        saves: AtomicUsize,
    }
    impl SessionStore for FailingRefreshStore {
        fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
            Ok(None)
        }
        fn save(&self, _: &StoredSession) -> Result<(), SessionStoreError> {
            if self.saves.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(())
            } else {
                Err(SessionStoreError::Io(std::io::Error::other("save failure")))
            }
        }
        fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
            Err(SessionStoreError::Io(std::io::Error::other(
                "clear failure",
            )))
        }
    }
    const N: usize = 16;
    let sim = Simulator::new();
    let transport: Arc<dyn HttpTransport> = Arc::new(BarrierTransport {
        inner: sim.clone(),
        barrier: tokio::sync::Barrier::new(N),
        seen: AtomicUsize::new(0),
        gate_n: N,
    });
    let client = Client::new(
        "synthetic-id",
        "app-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(Arc::new(FailingRefreshStore::default())),
    )
    .await
    .unwrap();
    let mut tasks = Vec::new();
    for _ in 0..N {
        let client = client.clone();
        tasks.push(tokio::spawn(async move {
            client.post_json("b2_list_buckets", empty_body()).await
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap().status(), StatusCode::OK);
    }
    assert_eq!(sim.calls().get("b2_authorize_account"), Some(&2));
    let report = client.take_persistence_warnings();
    assert_eq!(
        report
            .warnings
            .iter()
            .map(|w| w.operation)
            .collect::<Vec<_>>(),
        [PersistenceOperation::Clear, PersistenceOperation::Save]
    );
    assert_eq!(report.dropped, 0);
}

#[tokio::test]
async fn authorize_refuses_an_invalid_s3_url_before_adopting_a_session() {
    let mut response: serde_json::Value = serde_json::from_str(MASTER).unwrap();
    response["apiInfo"]["storageApi"]["s3ApiUrl"] = serde_json::json!("https://example.invalid/");
    let auth = response.to_string();
    let transport = Canned::new((200, &auth), (200, "{}"));
    let calls = transport.calls.clone();
    let error = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(transport)),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidUrlHost);
    assert!(error.to_string().contains("invalid S3 host"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn authorization_part_size_uses_fallback_and_clamps_service_values() {
    for (reported, expected) in [
        (0, 100_000_000),
        (1, 5_000_000),
        (6_000_000_000u64, 5_000_000_000),
    ] {
        let mut response: serde_json::Value = serde_json::from_str(MASTER).unwrap();
        response["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(reported);
        let transport = Canned::new((200, &response.to_string()), (200, "{}"));
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(Arc::new(transport)),
        )
        .await
        .unwrap();
        assert_eq!(client.recommended_part_size(), expected);
    }
}

#[tokio::test]
async fn session_store_panics_during_construction_surface_as_session_errors() {
    #[derive(Debug)]
    struct PanicStore {
        load: bool,
    }
    impl SessionStore for PanicStore {
        fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
            assert!(!self.load, "synthetic cache load panic");
            Ok(None)
        }
        fn save(&self, _: &StoredSession) -> Result<(), SessionStoreError> {
            panic!("synthetic cache save panic")
        }
        fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
            panic!("cache construction must not clear the store")
        }
    }
    for load in [true, false] {
        let canned = Canned::new((200, MASTER), (200, "{}"));
        let calls = canned.calls.clone();
        let error = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(Arc::new(canned))
                .with_session_store(Arc::new(PanicStore { load })),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::SessionStore);
        assert!(error.to_string().contains("session store task failed"));
        assert_eq!(calls.load(Ordering::SeqCst), usize::from(!load));
    }
}

#[tokio::test(start_paused = true)]
async fn authorize_retries_throttling_and_unavailable() {
    let sim = Simulator::new().with_failures(vec![
        ScriptedFailure::new("b2_authorize_account", 1, 429, "too_many_requests", "busy"),
        ScriptedFailure::new(
            "b2_authorize_account",
            2,
            503,
            "service_unavailable",
            "busy",
        ),
    ]);
    let _client = sim_client(&sim, "app-key").await;
    assert_eq!(sim.calls()["b2_authorize_account"], 3);
}

#[tokio::test(start_paused = true)]
async fn configured_api_try_budget_bounds_initial_authorize() {
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_authorize_account",
        1,
        503,
        "service_unavailable",
        "busy",
    )]);
    let policy = crate::retry::RetryPolicy {
        api_tries: 1,
        ..Default::default()
    };
    let error = Client::new(
        "id",
        "key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .retry_policy(policy)
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status(), Some(503));
    assert_eq!(sim.calls()["b2_authorize_account"], 1);
}

#[derive(Debug)]
struct StalledRefreshTransport {
    authorizes: AtomicUsize,
    api_calls: AtomicUsize,
    barrier: tokio::sync::Barrier,
}

#[test]
fn refresh_restarts_persistence_worker_after_original_runtime_drops() {
    #[derive(Debug)]
    struct ExpireOnce {
        authorizes: AtomicUsize,
        api_calls: AtomicUsize,
    }
    impl HttpTransport for ExpireOnce {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async move {
                if request.uri().path().ends_with("b2_authorize_account") {
                    self.authorizes.fetch_add(1, Ordering::SeqCst);
                    return Ok(reply(200, Bytes::from_static(MASTER.as_bytes())));
                }
                let call = self.api_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    Ok(reply(401, expired_401_body()))
                } else {
                    Ok(reply(200, Bytes::from_static(b"{}")))
                }
            })
        }
    }
    let transport = Arc::new(ExpireOnce {
        authorizes: AtomicUsize::new(0),
        api_calls: AtomicUsize::new(0),
    });
    let first = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = first
        .block_on(Client::new(
            "id",
            "key",
            ClientOptions::new()
                .with_transport(transport.clone())
                .with_danger_accept_any_host(),
        ))
        .unwrap();
    drop(first);
    let second = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    second
        .block_on(client.send_api("b2_list_buckets", empty_body()))
        .unwrap();
    assert_eq!(transport.authorizes.load(Ordering::SeqCst), 2);
    assert_eq!(transport.api_calls.load(Ordering::SeqCst), 2);
}

impl HttpTransport for StalledRefreshTransport {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async move {
            if request.uri().path().ends_with("b2_authorize_account") {
                let n = self.authorizes.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 2 {
                    std::future::pending::<()>().await;
                }
                return Ok(reply(200, Bytes::from_static(MASTER.as_bytes())));
            }
            let n = self.api_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if n <= 16 {
                self.barrier.wait().await;
            }
            if n <= 17 {
                Ok(reply(401, expired_401_body()))
            } else {
                Ok(reply(200, Bytes::from_static(b"{}")))
            }
        })
    }
}

#[tokio::test(start_paused = true)]
async fn stalled_refresh_bounds_sixteen_waiters_and_allows_new_generation() {
    for tries in [1, 3] {
        let transport = Arc::new(StalledRefreshTransport {
            authorizes: AtomicUsize::new(0),
            api_calls: AtomicUsize::new(0),
            barrier: tokio::sync::Barrier::new(16),
        });
        let policy = RetryPolicy {
            api_tries: tries,
            base: Duration::from_millis(10),
            cap: Duration::from_millis(20),
            ..Default::default()
        };
        let mut client = Client::new(
            "id",
            "key",
            ClientOptions::new()
                .with_transport(transport.clone())
                .retry_policy(policy)
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        Arc::get_mut(&mut client.inner).unwrap().timeout_api = Duration::from_millis(50);
        let started = tokio::time::Instant::now();
        let results = futures_util::future::join_all((0..16).map(|_| {
            let client = client.clone();
            async move { client.send_api("b2_list_buckets", empty_body()).await }
        }))
        .await;
        assert_eq!(
            tokio::time::Instant::now() - started,
            Duration::from_millis(50 * tries as u64 + 20 * (tries as u64 - 1)),
            "authorize wait budget must include each API try and capped backoff"
        );
        for result in results {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::RefreshStalled);
        }
        assert_eq!(transport.authorizes.load(Ordering::SeqCst), 2);
        client
            .clone()
            .send_api("b2_list_buckets", empty_body())
            .await
            .unwrap();
        assert_eq!(transport.authorizes.load(Ordering::SeqCst), 3);
    }
}

#[tokio::test]
async fn late_authorize_cannot_replace_a_newer_session() {
    #[derive(Debug)]
    struct WarnClear;
    impl SessionStore for WarnClear {
        fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
            Ok(None)
        }
        fn save(&self, _: &StoredSession) -> Result<(), SessionStoreError> {
            Ok(())
        }
        fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
            Err(SessionStoreError::Io(std::io::Error::other("clear failed")))
        }
    }
    #[derive(Debug)]
    struct LateAuthorize {
        calls: AtomicUsize,
        started: tokio::sync::Notify,
        release: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }
    impl HttpTransport for LateAuthorize {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async move {
                if request.uri().path().ends_with("b2_authorize_account") {
                    let nth = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                    if nth == 2 {
                        let release = self.release.lock().unwrap().take().unwrap();
                        self.started.notify_one();
                        release.await.unwrap();
                    }
                    let token = format!("token-{nth}");
                    return Ok(reply(
                        200,
                        Bytes::from(auth_json(
                            "https://api000.backblazeb2.com",
                            "https://f000.backblazeb2.com",
                            &token,
                        )),
                    ));
                }
                Ok(reply(200, Bytes::from_static(b"{}")))
            })
        }
    }
    for scenario in [2, 0, 1] {
        let (release, waiting) = tokio::sync::oneshot::channel();
        let transport = Arc::new(LateAuthorize {
            calls: AtomicUsize::new(0),
            started: tokio::sync::Notify::new(),
            release: std::sync::Mutex::new(Some(waiting)),
        });
        let client = Client::new(
            "id",
            "key",
            ClientOptions::new()
                .with_transport(transport.clone())
                .with_session_store(Arc::new(WarnClear))
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let (old_session, old_attempt) = client.inner.current();
        let old_client = client.clone();
        let old_snapshot = old_session.clone();
        let old_generation = old_attempt.clone();
        let old = tokio::spawn(async move {
            old_client
                .inner
                .refresh_session(&old_snapshot, &old_generation)
                .await
        });
        transport.started.notified().await;
        match scenario {
            0 => {
                // Only the session identity advances.
                client.inner.session.write().unwrap().session = Arc::new((*old_session).clone());
            }
            1 => {
                // Only the generation identity advances.
                client.inner.session.write().unwrap().generation = Arc::default();
            }
            _ => {
                let next_attempt = {
                    let mut state = client.inner.session.write().unwrap();
                    state.generation = Arc::default();
                    state.generation.clone()
                };
                client
                    .inner
                    .refresh_session(&old_session, &next_attempt)
                    .await
                    .unwrap();
                assert_eq!(client.inner.current().0.token(), "token-3");
            }
        }
        let protected = client.inner.current();
        release.send(()).unwrap();
        old.await.unwrap().unwrap();
        let current = client.inner.current();
        if scenario == 2 {
            assert_eq!(
                current.0.token(),
                "token-3",
                "stale refresh installed token-2"
            );
        }
        assert!(
            Arc::ptr_eq(&current.0, &protected.0),
            "late authorize replaced the current session in scenario {scenario}"
        );
        assert!(
            Arc::ptr_eq(&current.1, &protected.1),
            "late authorize replaced the current generation in scenario {scenario}"
        );
        assert!(
            client
                .take_persistence_warnings()
                .warnings
                .iter()
                .any(|warning| warning.operation == PersistenceOperation::Clear)
        );
    }
}

async fn newer_generation_survives_old_refresh(late_failure: bool) {
    #[derive(Debug)]
    struct DeferredAuthorize {
        calls: AtomicUsize,
        started: tokio::sync::Notify,
        release: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
        late_failure: bool,
    }
    impl HttpTransport for DeferredAuthorize {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async move {
                if request.uri().path().ends_with("b2_authorize_account") {
                    if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        return Ok(reply(200, Bytes::from_static(MASTER.as_bytes())));
                    }
                    self.started.notify_one();
                    if self.late_failure {
                        let release = self.release.lock().unwrap().take().unwrap();
                        release.await.unwrap();
                        return Ok(reply(
                            503,
                            Bytes::from_static(
                                br#"{"status":503,"code":"service_unavailable","message":"busy"}"#,
                            ),
                        ));
                    }
                    std::future::pending::<Result<Response<Bytes>, TransportError>>().await
                } else {
                    Ok(reply(200, empty_body()))
                }
            })
        }
    }
    let (release, waiting) = tokio::sync::oneshot::channel();
    let transport = Arc::new(DeferredAuthorize {
        calls: AtomicUsize::new(0),
        started: tokio::sync::Notify::new(),
        release: std::sync::Mutex::new(Some(waiting)),
        late_failure,
    });
    let mut client = Client::new(
        "id",
        "key",
        ClientOptions::new()
            .with_transport(transport.clone())
            .retry_policy(RetryPolicy {
                api_tries: 1,
                ..Default::default()
            })
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    Arc::get_mut(&mut client.inner).unwrap().timeout_api = Duration::from_millis(50);
    let (session, old_attempt) = client.inner.current();
    let old_client = client.clone();
    let old = tokio::spawn(async move {
        old_client
            .inner
            .refresh(&session, old_attempt, &AtomicBool::new(false))
            .await
    });
    transport.started.notified().await;
    let next_attempt = {
        let mut state = client.inner.session.write().unwrap();
        state.generation = Arc::default();
        state.generation.clone()
    };
    if late_failure {
        release.send(()).unwrap();
    } else {
        tokio::time::advance(Duration::from_millis(60)).await;
    }
    assert!(old.await.unwrap().is_err());
    assert!(
        Arc::ptr_eq(&client.inner.current().1, &next_attempt),
        "old refresh cleared the newer generation"
    );
}

#[tokio::test(start_paused = true)]
async fn failed_old_refresh_keeps_newer_generation() {
    newer_generation_survives_old_refresh(true).await;
}

#[tokio::test(start_paused = true)]
async fn timed_out_old_refresh_keeps_newer_generation() {
    newer_generation_survives_old_refresh(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn timed_out_store_clear_cannot_erase_newer_refresh_save() {
    #[derive(Debug)]
    struct BlockingStore {
        saved: std::sync::Mutex<Option<StoredSession>>,
        saves: AtomicUsize,
        clears: AtomicUsize,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        finished: std::sync::mpsc::Sender<()>,
    }
    impl SessionStore for BlockingStore {
        fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
            Ok(self.saved.lock().unwrap().clone())
        }
        fn save(&self, snapshot: &StoredSession) -> Result<(), SessionStoreError> {
            *self.saved.lock().unwrap() = Some(snapshot.clone());
            self.saves.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
            if self.clears.fetch_add(1, Ordering::SeqCst) == 0 {
                self.entered.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
                *self.saved.lock().unwrap() = None;
                self.finished.send(()).unwrap();
                return Err(SessionStoreError::Io(std::io::Error::other(
                    "late clear failed",
                )));
            }
            *self.saved.lock().unwrap() = None;
            Ok(())
        }
    }
    #[derive(Debug, Default)]
    struct TwoRefreshes(AtomicUsize);
    impl HttpTransport for TwoRefreshes {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if request.uri().path().ends_with("b2_authorize_account") {
                reply(200, Bytes::from_static(MASTER.as_bytes()))
            } else if self.0.fetch_add(1, Ordering::SeqCst) < 2 {
                reply(401, expired_401_body())
            } else {
                reply(200, empty_body())
            };
            Box::pin(async move { Ok(response) })
        }
    }
    let (entered_send, entered_recv) = std::sync::mpsc::channel();
    let (release_send, release_recv) = std::sync::mpsc::channel();
    let (finished_send, finished_recv) = std::sync::mpsc::channel();
    let store = Arc::new(BlockingStore {
        saved: std::sync::Mutex::new(None),
        saves: AtomicUsize::new(0),
        clears: AtomicUsize::new(0),
        entered: entered_send,
        release: std::sync::Mutex::new(release_recv),
        finished: finished_send,
    });
    let policy = RetryPolicy {
        api_tries: 1,
        ..Default::default()
    };
    let mut client = Client::new(
        "id",
        "key",
        ClientOptions::new()
            .with_transport(Arc::new(TwoRefreshes::default()))
            .with_session_store(store.clone())
            .retry_policy(policy)
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    Arc::get_mut(&mut client.inner).unwrap().timeout_api = Duration::from_millis(30);
    let first_client = client.clone();
    let first =
        tokio::spawn(async move { first_client.send_api("b2_list_buckets", empty_body()).await });
    tokio::task::spawn_blocking(move || entered_recv.recv_timeout(Duration::from_secs(2)).unwrap())
        .await
        .unwrap();
    assert_eq!(
        first.await.unwrap().unwrap_err().kind(),
        ErrorKind::RefreshStalled
    );
    Arc::get_mut(&mut client.inner).unwrap().timeout_api = Duration::from_secs(2);
    let second_client = client.clone();
    let second = tokio::spawn(async move {
        second_client
            .send_api("b2_list_buckets", empty_body())
            .await
    });
    // The former detached clear lets the second save finish first. The ordered worker
    // may hold the second refresh here until the old clear is released.
    let _ = tokio::time::timeout(Duration::from_millis(100), async {
        while store.saves.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    release_send.send(()).unwrap();
    tokio::task::spawn_blocking(move || {
        finished_recv.recv_timeout(Duration::from_secs(2)).unwrap()
    })
    .await
    .unwrap();
    assert_eq!(second.await.unwrap().unwrap().status(), StatusCode::OK);
    assert!(
        store.saved.lock().unwrap().is_some(),
        "late clear erased the newer save"
    );
    assert!(
        client
            .take_persistence_warnings()
            .warnings
            .iter()
            .any(|w| w.operation == PersistenceOperation::Clear)
    );
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn refusal_and_empty_head_preserve_original_401() {
    for (method, body, expected_code) in [
        (http::Method::HEAD, "", None),
        (
            http::Method::GET,
            r#"{"code":"email_not_verified","message":"verify email"}"#,
            Some("email_not_verified"),
        ),
    ] {
        let mock = Arc::new(Canned::new((200, MASTER), (401, body)));
        let client = Client::new(
            "id",
            "key",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let (response, _) = client
            .download_with_method(method, "/file/bucket/name", None, 1, None)
            .await;
        let response = response.unwrap();
        assert_eq!(response.status(), 401);
        let err = client
            .download_error(response, "/file/bucket/name", None)
            .await;
        assert_eq!(err.status(), Some(401));
        assert_eq!(err.b2_code(), expected_code);
        assert_eq!(mock.calls.load(Ordering::SeqCst), 2);
    }
}

#[tokio::test(start_paused = true)]
async fn concurrent_expirations_share_exhausted_authorize_error() {
    const N: usize = 8;
    let tries = crate::retry::RetryPolicy::default().api_tries;
    let sim = Simulator::new().with_failures(
        (2..=tries + 1)
            .map(|n| {
                ScriptedFailure::new(
                    "b2_authorize_account",
                    u64::from(n),
                    503,
                    "service_unavailable",
                    "busy",
                )
            })
            .collect(),
    );
    let transport = Arc::new(BarrierTransport {
        inner: sim.clone(),
        barrier: tokio::sync::Barrier::new(N),
        seen: AtomicUsize::new(0),
        gate_n: N,
    });
    let client = Client::new(
        "id",
        "key",
        ClientOptions::new()
            .with_transport(transport)
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let results = futures_util::future::join_all(
        (0..N).map(|_| client.send_api("b2_list_buckets", empty_body())),
    )
    .await;
    for result in results {
        let err = result.unwrap_err();
        assert_eq!(err.status(), Some(503));
        assert_eq!(err.b2_code(), Some("service_unavailable"));
    }
    assert_eq!(sim.calls()["b2_authorize_account"], u64::from(tries) + 1);
}

#[tokio::test(start_paused = true)]
async fn stale_failed_refresh_yields_to_newer_successful_session() {
    let tries = crate::retry::RetryPolicy::default().api_tries;
    let sim = Simulator::new().with_failures(
        (2..=tries + 1)
            .map(|nth| {
                ScriptedFailure::new(
                    "b2_authorize_account",
                    u64::from(nth),
                    503,
                    "service_unavailable",
                    "busy",
                )
            })
            .collect(),
    );
    let client = sim_client(&sim, "app-key").await;
    let (old_session, old_attempt) = client.inner.current();

    // B holds the G1 request snapshot while A fails and C repairs the session.
    let (release_b, wait_b) = tokio::sync::oneshot::channel();
    let b_client = client.clone();
    let b_session = old_session.clone();
    let b_attempt = old_attempt.clone();
    let b_task = tokio::spawn(async move {
        wait_b.await.unwrap();
        let refreshed = AtomicBool::new(false);
        b_client
            .inner
            .refresh(&b_session, b_attempt, &refreshed)
            .await?;
        b_client.send_api("b2_list_buckets", empty_body()).await
    });
    let a = AtomicBool::new(false);
    assert_eq!(
        client
            .inner
            .refresh(&old_session, old_attempt.clone(), &a)
            .await
            .unwrap_err()
            .status(),
        Some(503)
    );
    let (_, next_attempt) = client.inner.current();
    let c = AtomicBool::new(false);
    client
        .inner
        .refresh(&old_session, next_attempt, &c)
        .await
        .unwrap();
    assert!(!Arc::ptr_eq(&old_session, &client.inner.current().0));

    release_b.send(()).unwrap();
    let response = b_task.await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(sim.calls()["b2_authorize_account"], u64::from(tries) + 2);
}
