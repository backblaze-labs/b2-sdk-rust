//! The default HTTP backend: `reqwest` and a raw-path Hyper client on `rustls`, with redirects
//! disabled, a host allowlist and the §9 timeout defaults (R6, R9).
//!
//! Redirects are disabled so a `3xx` can never carry the authorization token to another host. Every
//! outgoing request's host is validated against the configured [`HostPolicy`] as defense in depth —
//! the `Client` already validates the URLs it adopts, but the backend refuses to send to a
//! non-allowlisted host regardless. There is no whole-call timeout; the caller bounds an operation
//! with its own deadline (R9).

use super::host::{self, HostPolicy};
use super::{BoxFuture, HttpTransport, RequestBody, ResponseBody, TransportError};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use http::{Request, Response};
use http_body_util::{BodyExt, Full};
use hyper::rt::{Read as HyperRead, ReadBufCursor, Write as HyperWrite};
use hyper_rustls::ConfigBuilderExt;
use hyper_util::client::legacy::{
    Client as HyperClient,
    connect::{Connected, Connection, HttpConnector, proxy::Tunnel},
};
use hyper_util::client::proxy::matcher::Matcher;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tower::Service;

// A stream records progress, while the caller's select! watchdog remains runnable even when
// the HTTP stack stops polling that stream because its socket is backpressured.
struct TimedBody<S> {
    inner: S,
    last_progress_ms: Arc<AtomicU64>,
    epoch: tokio::time::Instant,
    completed: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl<S> TimedBody<S> {
    fn new(inner: S, last_progress_ms: Arc<AtomicU64>, epoch: tokio::time::Instant) -> Self {
        Self {
            inner,
            last_progress_ms,
            epoch,
            completed: None,
        }
    }

    fn with_completion(mut self, completed: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.completed = Some(completed);
        self
    }
}

impl<S, E> Stream for TimedBody<S>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
{
    type Item = Result<Bytes, E>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let item = Pin::new(&mut self.inner).poll_next(cx);
        if matches!(item, Poll::Ready(None)) {
            self.last_progress_ms.store(
                self.epoch.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                Ordering::Release,
            );
            if let Some(completed) = &self.completed {
                completed.store(true, Ordering::Release);
            }
        }
        if let Poll::Ready(Some(Ok(bytes))) = &item
            && !bytes.is_empty()
        {
            self.last_progress_ms.store(
                self.epoch.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                Ordering::Release,
            );
        }
        item
    }
}

async fn watch_idle<F: Future>(
    future: F,
    last_progress_ms: Arc<AtomicU64>,
    epoch: tokio::time::Instant,
    idle: Duration,
    response_phase: Option<(Arc<std::sync::atomic::AtomicBool>, Duration)>,
) -> Result<F::Output, TransportError> {
    tokio::pin!(future);
    loop {
        let observed = last_progress_ms.load(Ordering::Acquire);
        let active_idle = response_phase
            .as_ref()
            .map_or(idle, |(done, response_idle)| {
                if done.load(Ordering::Acquire) {
                    *response_idle
                } else {
                    idle
                }
            });
        let deadline = epoch + Duration::from_millis(observed).saturating_add(active_idle);
        tokio::select! {
            biased;
            output = &mut future => return Ok(output),
            _ = tokio::time::sleep_until(deadline) => {
                let latest = last_progress_ms.load(Ordering::Acquire);
                let active_idle = response_phase.as_ref().map_or(idle, |(done, response_idle)| {
                    if done.load(Ordering::Acquire) { *response_idle } else { idle }
                });
                if tokio::time::Instant::now()
                    >= epoch + Duration::from_millis(latest).saturating_add(active_idle)
                {
                    return Err(TransportError::outcome_unknown("transfer idle timeout"));
                }
            }
        }
    }
}

fn timed_response_body(stream: ResponseBody, idle: Duration) -> ResponseBody {
    let epoch = tokio::time::Instant::now();
    let progress = Arc::new(AtomicU64::new(0));
    let timed = TimedBody::new(stream, progress.clone(), epoch);
    Box::pin(futures_util::stream::unfold(
        (Some(timed), progress, epoch),
        move |(stream, progress, epoch)| async move {
            let mut stream = stream?;
            // Time spent with the response body unpolled belongs to the consumer, not the peer.
            progress.store(
                epoch.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                Ordering::Release,
            );
            match watch_idle(stream.next(), progress.clone(), epoch, idle, None).await {
                Ok(Some(item)) => Some((item, (Some(stream), progress, epoch))),
                Ok(None) => None,
                Err(error) => Some((Err(error), (None, progress, epoch))),
            }
        },
    ))
}

/// Default connect timeout (Core SDKs §9).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(46);
const API_TIMEOUT: Duration = Duration::from_secs(1200);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(128);
/// Default idle-pool timeout (Core SDKs §9).
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
// B2 documents up to 10,000 entries per page (maxFileCount) and a 7,000-byte
// budget for each file name and its fileInfo. Including other metadata and
// JSON encoding, a maximum-size list page is roughly 78–100 MB. B2 publishes
// no response-body ceiling. The SDK sets this 256 MiB guard to leave headroom
// for valid replies and bound buffering from hostile or faulty endpoints.
// https://www.backblaze.com/apidocs/b2-list-file-names
// https://www.backblaze.com/apidocs/b2-upload-file
const API_RESPONSE_LIMIT: usize = 256 * 1024 * 1024;
const FILE_NO_LENGTH_LIMIT: usize = 8 * 1024 * 1024;
const FILE_RESPONSE_LIMIT: usize = 64 * 1024 * 1024;
const FILE_LENGTH_MARGIN: usize = 8 * 1024;

type RawConnector = hyper_rustls::HttpsConnector<HttpConnector>;
type RawPathClient = HyperClient<ConnectTimeout<RawConnector>, Full<Bytes>>;
type ForwardProxyClient = HyperClient<ConnectTimeout<ForwardProxyConnector>, Full<Bytes>>;
type TunnelConnector = hyper_rustls::HttpsConnector<Tunnel<RawConnector>>;
type TunnelProxyClient = HyperClient<ConnectTimeout<TunnelConnector>, Full<Bytes>>;
type RawConnection = hyper_rustls::MaybeHttpsStream<hyper_util::rt::TokioIo<tokio::net::TcpStream>>;
type BoxError = Box<dyn std::error::Error + Send + Sync>;

// Apply the connect timeout to TCP, proxy CONNECT and TLS, without timing out a slow response.
#[derive(Clone, Debug)]
struct ConnectTimeout<C>(C, Duration);
impl<C> Service<http::Uri> for ConnectTimeout<C>
where
    C: Service<http::Uri>,
    C::Future: Send + 'static,
    C::Error: Into<BoxError>,
{
    type Response = C::Response;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(cx).map_err(Into::into)
    }
    fn call(&mut self, uri: http::Uri) -> Self::Future {
        let connection = self.0.call(uri);
        let timeout = self.1;
        Box::pin(async move {
            let result =
                tokio::time::timeout(timeout, connection)
                    .await
                    .map_err(|_| -> BoxError {
                        std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timeout").into()
                    })?;
            result.map_err(Into::into)
        })
    }
}

// An HTTP forward proxy must receive the absolute URI, not origin-form. Hyper selects that form
// when the connection is marked as proxied. HTTPS proxies use CONNECT instead.
#[derive(Clone)]
struct ForwardProxyConnector {
    connector: RawConnector,
    destination: http::Uri,
}

struct ForwardProxyConnection<C>(C);

impl<C: Connection> Connection for ForwardProxyConnection<C> {
    fn connected(&self) -> Connected {
        self.0.connected().proxy(true)
    }
}
impl<C: HyperRead + Unpin> HyperRead for ForwardProxyConnection<C> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<Result<(), std::io::Error>> {
        Pin::new(&mut self.get_mut().0).poll_read(cx, buf)
    }
}
impl<C: HyperWrite + Unpin> HyperWrite for ForwardProxyConnection<C> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<Result<usize, std::io::Error>> {
        Pin::new(&mut self.get_mut().0).poll_write(cx, buf)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), std::io::Error>> {
        Pin::new(&mut self.get_mut().0).poll_flush(cx)
    }
    fn poll_shutdown(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), std::io::Error>> {
        Pin::new(&mut self.get_mut().0).poll_shutdown(cx)
    }
}
impl Service<http::Uri> for ForwardProxyConnector {
    type Response = ForwardProxyConnection<RawConnection>;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.connector.poll_ready(cx)
    }
    fn call(&mut self, _destination: http::Uri) -> Self::Future {
        let connection = self.connector.call(self.destination.clone());
        Box::pin(async move { connection.await.map(ForwardProxyConnection) })
    }
}

/// The `reqwest` + `rustls` [`HttpTransport`], with raw-path name downloads.
///
/// Buffered API responses use the advertised body length, with a 256 MiB ceiling
/// that also applies when the length is unknown. Buffered `/file/` responses use
/// Content-Length plus 8 KiB, up to 64 MiB, or 8 MiB when no length is available.
/// Use [`HttpTransport::execute_stream`] for large file bodies.
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: reqwest::Client,
    upload_client: reqwest::Client,
    raw_path_client: RawPathClient,
    raw_connector: RawConnector,
    raw_tls: rustls::ClientConfig,
    proxy_matcher: Arc<Matcher>,
    forward_clients: Arc<Mutex<HashMap<http::Uri, ForwardProxyClient>>>,
    tunnel_clients: Arc<Mutex<HashMap<http::Uri, TunnelProxyClient>>>,
    policy: HostPolicy,
    connect_timeout: Duration,
    timeout_transfer: Duration,
    timeout_api: Duration,
}

/// Configures the built-in HTTP backend before constructing it.
#[derive(Debug, Clone, Copy)]
pub struct ReqwestTransportBuilder {
    policy: HostPolicy,
    connect_timeout: Duration,
    timeout_api: Duration,
    timeout_transfer: Duration,
}

impl ReqwestTransportBuilder {
    /// Selects the host policy used for every outgoing request.
    pub fn host_policy(mut self, policy: HostPolicy) -> Self {
        self.policy = policy;
        self
    }
    /// Sets the connection deadline.
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }
    /// Sets the API response idle deadline.
    pub fn timeout_api(mut self, timeout: Duration) -> Self {
        self.timeout_api = timeout;
        self
    }
    /// Sets the transfer idle deadline.
    pub fn timeout_transfer(mut self, timeout: Duration) -> Self {
        self.timeout_transfer = timeout;
        self
    }
    /// Builds the transport with validated, nonzero durations.
    pub fn build(self) -> Result<ReqwestTransport, TransportError> {
        if self.connect_timeout.is_zero()
            || self.timeout_api.is_zero()
            || self.timeout_transfer.is_zero()
        {
            return Err(TransportError::new("timeouts must be nonzero"));
        }
        ReqwestTransport::build(self)
    }
}

impl ReqwestTransport {
    /// Starts a configurable backend builder with production defaults and strict host validation.
    pub fn builder() -> ReqwestTransportBuilder {
        ReqwestTransportBuilder {
            policy: HostPolicy::Strict,
            connect_timeout: CONNECT_TIMEOUT,
            timeout_api: API_TIMEOUT,
            timeout_transfer: TRANSFER_TIMEOUT,
        }
    }

    /// Builds a backend that enforces `policy` on every request host.
    pub fn new(policy: HostPolicy) -> Result<Self, TransportError> {
        Self::builder().host_policy(policy).build()
    }

    fn build(options: ReqwestTransportBuilder) -> Result<Self, TransportError> {
        // The API client has a response read ceiling. Uploads use a separate client because
        // reqwest's read timeout also runs while a progressing request body is still being sent.
        let build_client = |read_timeout: Option<Duration>| {
            let builder = reqwest::Client::builder()
                .no_gzip()
                .no_brotli()
                .no_deflate()
                .no_zstd()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(options.connect_timeout)
                .pool_idle_timeout(POOL_IDLE_TIMEOUT);
            let builder = if let Some(timeout) = read_timeout {
                builder.read_timeout(timeout)
            } else {
                builder
            };
            builder
                .build()
                .map_err(|e| TransportError::new(format!("building reqwest client: {e}")))
        };
        let client = build_client(Some(options.timeout_api))?;
        let upload_client = build_client(None)?;
        let mut connector = HttpConnector::new();
        connector.enforce_http(false);
        connector.set_connect_timeout(Some(options.connect_timeout));
        let raw_tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .and_then(|builder| builder.try_with_platform_verifier())
        .map_err(|_| TransportError::new("building TLS verifier failed"))?
        .with_no_client_auth();
        let raw_connector = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(raw_tls.clone())
            .https_or_http()
            .enable_http1()
            .wrap_connector(connector);
        let raw_path_client = HyperClient::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .pool_idle_timeout(POOL_IDLE_TIMEOUT)
            .build(ConnectTimeout(
                raw_connector.clone(),
                options.connect_timeout,
            ));
        Ok(Self {
            client,
            upload_client,
            raw_path_client,
            raw_connector,
            raw_tls,
            proxy_matcher: Arc::new(Matcher::from_system()),
            forward_clients: Arc::new(Mutex::new(HashMap::new())),
            tunnel_clients: Arc::new(Mutex::new(HashMap::new())),
            policy: options.policy,
            connect_timeout: options.connect_timeout,
            timeout_transfer: options.timeout_transfer,
            timeout_api: options.timeout_api,
        })
    }

    // Hyper accepts `http::Uri` directly and keeps dot segments intact. Host validation is
    // performed before either transport sees the request; Hyper does not follow redirects.
    async fn send_raw_path(
        &self,
        request: Request<Bytes>,
    ) -> Result<Response<ResponseBody>, TransportError> {
        let proxy = self.proxy_matcher.intercept(request.uri());
        let (parts, body) = request.into_parts();
        let mut request = Request::from_parts(parts, Full::new(body));
        let response =
            if let Some(proxy) = proxy {
                if request.uri().scheme_str() == Some("https") {
                    let client = {
                        let mut clients = self.tunnel_clients.lock().map_err(|_| {
                            TransportError::new("proxy connection pool unavailable")
                        })?;
                        clients
                            .entry(proxy.uri().clone())
                            .or_insert_with(|| {
                                let mut tunnel =
                                    Tunnel::new(proxy.uri().clone(), self.raw_connector.clone());
                                if let Some(auth) = proxy.basic_auth() {
                                    tunnel = tunnel.with_auth(auth.clone());
                                }
                                let connector = hyper_rustls::HttpsConnectorBuilder::new()
                                    .with_tls_config(self.raw_tls.clone())
                                    .https_or_http()
                                    .enable_http1()
                                    .wrap_connector(tunnel);
                                HyperClient::builder(TokioExecutor::new())
                                    .pool_timer(TokioTimer::new())
                                    .pool_idle_timeout(POOL_IDLE_TIMEOUT)
                                    .build(ConnectTimeout(connector, self.connect_timeout))
                            })
                            .clone()
                    };
                    tokio::time::timeout(self.timeout_transfer, client.request(request))
                        .await
                        .map_err(|_| TransportError::outcome_unknown("transfer idle timeout"))?
                } else {
                    if let Some(auth) = proxy.basic_auth() {
                        request
                            .headers_mut()
                            .insert(http::header::PROXY_AUTHORIZATION, auth.clone());
                    }
                    let client = {
                        let mut clients = self.forward_clients.lock().map_err(|_| {
                            TransportError::new("proxy connection pool unavailable")
                        })?;
                        clients
                            .entry(proxy.uri().clone())
                            .or_insert_with(|| {
                                let connector = ForwardProxyConnector {
                                    connector: self.raw_connector.clone(),
                                    destination: proxy.uri().clone(),
                                };
                                HyperClient::builder(TokioExecutor::new())
                                    .pool_timer(TokioTimer::new())
                                    .pool_idle_timeout(POOL_IDLE_TIMEOUT)
                                    .build(ConnectTimeout(connector, self.connect_timeout))
                            })
                            .clone()
                    };
                    tokio::time::timeout(self.timeout_transfer, client.request(request))
                        .await
                        .map_err(|_| TransportError::outcome_unknown("transfer idle timeout"))?
                }
            } else {
                tokio::time::timeout(self.timeout_transfer, self.raw_path_client.request(request))
                    .await
                    .map_err(|_| TransportError::outcome_unknown("transfer idle timeout"))?
            }
            .map_err(|error| {
                if error.is_connect() {
                    TransportError::new("connecting request failed")
                } else {
                    TransportError::outcome_unknown("sending request failed")
                }
            })?;
        let (parts, body) = response.into_parts();
        let stream: ResponseBody = Box::pin(body.into_data_stream().map(|chunk| {
            chunk.map_err(|_| TransportError::new("reading streaming response failed"))
        }));
        Ok(Response::from_parts(
            parts,
            timed_response_body(stream, self.timeout_transfer),
        ))
    }

    async fn send_stream(
        &self,
        request: Request<Bytes>,
    ) -> Result<Response<ResponseBody>, TransportError> {
        let url = request.uri().to_string();
        host::validate(&url, self.policy)
            .map_err(|_| TransportError::new("invalid request host"))?;
        if request.uri().path().contains("/file/") {
            return self.send_raw_path(request).await;
        }
        let (parts, body) = request.into_parts();
        let response = self
            .client
            .request(parts.method, url)
            .headers(parts.headers)
            .body(body)
            .send()
            .await
            .map_err(|_| TransportError::new("sending streaming request failed"))?;
        let status = response.status();
        let headers = response.headers().clone();
        let stream: ResponseBody = Box::pin(response.bytes_stream().map(|chunk| {
            chunk.map_err(|_| TransportError::new("reading streaming response failed"))
        }));
        let mut out = Response::new(timed_response_body(stream, self.timeout_transfer));
        *out.status_mut() = status;
        *out.headers_mut() = headers;
        Ok(out)
    }

    async fn send_upload(
        &self,
        request: Request<RequestBody>,
    ) -> Result<Response<Bytes>, TransportError> {
        let url = request.uri().to_string();
        host::validate(&url, self.policy)
            .map_err(|_| TransportError::new("invalid upload host"))?;
        let (parts, body) = request.into_parts();
        let epoch = tokio::time::Instant::now();
        let progress = Arc::new(AtomicU64::new(0));
        let completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let send = self
            .upload_client
            .request(parts.method, url)
            .headers(parts.headers)
            .body(reqwest::Body::wrap_stream(
                TimedBody::new(body, progress.clone(), epoch).with_completion(completed.clone()),
            ))
            .send();
        let response = watch_idle(
            send,
            progress,
            epoch,
            self.timeout_transfer,
            Some((completed, self.timeout_api)),
        )
        .await?
        .map_err(|error| {
            if error.is_connect() {
                TransportError::new("connecting upload failed")
            } else {
                TransportError::outcome_unknown("sending upload failed")
            }
        })?;
        buffer_api_response(response, |_| {
            TransportError::outcome_unknown("reading upload response failed")
        })
        .await
    }

    async fn send(&self, request: Request<Bytes>) -> Result<Response<Bytes>, TransportError> {
        let url = request.uri().to_string();
        host::validate(&url, self.policy)
            .map_err(|e| TransportError::with_sanitized_diagnostic(e.to_string(), false))?;
        if request.uri().path().contains("/file/") {
            let (parts, body) = self.send_raw_path(request).await?.into_parts();
            let limit = buffered_file_limit(&parts.headers);
            let body = body.map(|chunk| {
                chunk.map_err(|_| TransportError::outcome_unknown("reading response body failed"))
            });
            return Ok(Response::from_parts(
                parts,
                buffer_response_body(body, limit).await?,
            ));
        }

        let (parts, body) = request.into_parts();
        let resp = self
            .client
            .request(parts.method, url)
            .headers(parts.headers)
            .body(body)
            .send()
            .await
            .map_err(|e| {
                let connection_failure = e.is_connect();
                let details = format!("sending request: {:?}", redact_error_url(e));
                TransportError::with_sanitized_diagnostic(details, !connection_failure)
            })?;

        let response_url = resp.url().clone();
        buffer_api_response(resp, |error| {
            // Streaming body errors can omit the response URL.
            let error = if error.url().is_none() {
                error.with_url(response_url.clone())
            } else {
                error
            };
            TransportError::with_sanitized_diagnostic(
                format!("reading response body: {:?}", redact_error_url(error)),
                true,
            )
        })
        .await
    }
}

fn buffered_file_limit(headers: &http::HeaderMap) -> usize {
    headers
        .get(http::header::CONTENT_LENGTH)
        .and_then(|header| header.to_str().ok())
        .and_then(|length| length.parse::<u64>().ok())
        .map_or(FILE_NO_LENGTH_LIMIT, |length| {
            usize::try_from(length)
                .unwrap_or(FILE_RESPONSE_LIMIT)
                .saturating_add(FILE_LENGTH_MARGIN)
                .min(FILE_RESPONSE_LIMIT)
        })
}

async fn buffer_api_response(
    response: reqwest::Response,
    read_error: impl Fn(reqwest::Error) -> TransportError,
) -> Result<Response<Bytes>, TransportError> {
    let limit = match response.content_length() {
        Some(length) if length > API_RESPONSE_LIMIT as u64 => {
            return Err(TransportError::response_too_large());
        }
        Some(length) => length as usize,
        None => API_RESPONSE_LIMIT,
    };
    let status = response.status();
    let headers = response.headers().clone();
    let body = response
        .bytes_stream()
        .map(|chunk| chunk.map_err(&read_error));
    let mut response = Response::new(buffer_response_body(body, limit).await?);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}

async fn buffer_response_body(
    body: impl futures_util::Stream<Item = Result<Bytes, TransportError>>,
    limit: usize,
) -> Result<Bytes, TransportError> {
    futures_util::pin_mut!(body);
    let mut bytes = Vec::new();
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        if chunk.len() > limit - bytes.len() {
            return Err(TransportError::response_too_large());
        }
        let needed = bytes.len() + chunk.len();
        if needed > bytes.capacity() {
            // Keep amortized growth, but never request more capacity than the response limit.
            let capacity = bytes.capacity().saturating_mul(2).max(needed).min(limit);
            bytes
                .try_reserve_exact(capacity - bytes.len())
                .map_err(|_| {
                    TransportError::with_sanitized_diagnostic(
                        "allocating buffered response failed".into(),
                        true,
                    )
                })?;
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(bytes))
}

impl HttpTransport for ReqwestTransport {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(self.send(request))
    }

    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(self.send_upload(request))
    }

    fn execute_stream(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
        Box::pin(self.send_stream(request))
    }
}

fn redact_error_url(mut error: reqwest::Error) -> reqwest::Error {
    if let Some(url) = error.url_mut() {
        let clean = crate::secret::redact_url(url.as_str());
        if let std::borrow::Cow::Owned(clean) = clean {
            match clean.parse() {
                Ok(clean) => *url = clean,
                Err(_) => return error.without_url(),
            }
        }
    }
    error
}

#[cfg(test)]
#[path = "reqwest_backend_tests.rs"]
mod tests;
