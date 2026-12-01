//! The default HTTP backend: `reqwest` on `rustls`, with redirects disabled, a host allowlist and
//! the §9 timeout defaults (R6, R9).
//!
//! Redirects are disabled so a `3xx` can never carry the authorization token to another host. Every
//! outgoing request's host is validated against the configured [`HostPolicy`] as defense in depth —
//! the `Client` already validates the URLs it adopts, but the backend refuses to send to a
//! non-allowlisted host regardless. There is no whole-call timeout; the caller bounds an operation
//! with its own deadline (R9).

use super::host::{self, HostPolicy};
use super::{BoxFuture, HttpTransport, ResponseBody, TransportError};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{Request, Response};
use std::time::Duration;

/// Default connect timeout (Core SDKs §9).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default idle-pool timeout (Core SDKs §9).
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// The `reqwest` + `rustls` [`HttpTransport`].
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: reqwest::Client,
    policy: HostPolicy,
}

impl ReqwestTransport {
    /// Builds a backend that enforces `policy` on every request host.
    pub fn new(policy: HostPolicy) -> Result<Self, TransportError> {
        let client = reqwest::Client::builder()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_idle_timeout(POOL_IDLE_TIMEOUT)
            .build()
            .map_err(|e| TransportError::new(format!("building reqwest client: {e}")))?;
        Ok(Self { client, policy })
    }

    async fn send_stream(
        &self,
        request: Request<Bytes>,
    ) -> Result<Response<ResponseBody>, TransportError> {
        let url = request.uri().to_string();
        host::validate(&url, self.policy)
            .map_err(|_| TransportError::new("invalid request host"))?;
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
        let mut out = Response::new(stream);
        *out.status_mut() = status;
        *out.headers_mut() = headers;
        Ok(out)
    }

    async fn send(&self, request: Request<Bytes>) -> Result<Response<Bytes>, TransportError> {
        let url = request.uri().to_string();
        host::validate(&url, self.policy).map_err(|e| TransportError::new(e.to_string()))?;

        let (parts, body) = request.into_parts();
        let resp = self
            .client
            .request(parts.method, url)
            .headers(parts.headers)
            .body(body)
            .send()
            .await
            .map_err(|e| {
                if e.is_connect() {
                    TransportError::new("connecting request failed")
                } else {
                    TransportError::outcome_unknown("sending request failed")
                }
            })?;

        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp
            .bytes()
            .await
            .map_err(|_| TransportError::outcome_unknown("reading response body failed"))?;

        let mut out = Response::new(body);
        *out.status_mut() = status;
        *out.headers_mut() = headers;
        Ok(out)
    }
}

impl HttpTransport for ReqwestTransport {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(self.send(request))
    }

    fn execute_stream(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
        Box::pin(self.send_stream(request))
    }
}
