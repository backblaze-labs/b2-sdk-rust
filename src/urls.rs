//! Native B2 download URLs and prefix-scoped download authorization.
//!
//! A download token and a URL containing it are bearer credentials: anyone holding either can
//! download files covered by its prefix until expiry. An authorized URL uses the whole object name
//! as its prefix, so it also authorizes longer names beginning with that name. It is not an
//! exact-resource signed URL. Both values redact their `Debug` and `Display` output.
//!
//! # Raw-path sending recipe
//!
//! The default `reqwest-backend` feature provides a raw-path-preserving transport for native
//! by-name URLs. This example needs direct `http`, `bytes`, `futures-util`, and `tokio` dependencies
//! (Tokio's `io-util` feature). Pass a plain URL or `AuthorizedUrl::expose()` as `url`; do not log
//! the latter because it contains a bearer token. The caller checks status and handles body errors;
//! this low-level recipe does not add the SDK download helpers' retries or checksum verification.
//!
//! ```no_run
//! # #[cfg(feature = "reqwest-backend")]
//! use b2_sdk::transport::{HostPolicy, HttpTransport, ReqwestTransport};
//! # #[cfg(feature = "reqwest-backend")]
//! use futures_util::StreamExt;
//! # #[cfg(feature = "reqwest-backend")]
//! use tokio::io::AsyncWriteExt;
//!
//! # #[cfg(feature = "reqwest-backend")]
//! async fn save_native_url(url: &str, mut output: impl tokio::io::AsyncWrite + Unpin)
//!     -> Result<(), Box<dyn std::error::Error>>
//! {
//!     let request = http::Request::get(url).body(bytes::Bytes::new())?;
//!     let transport = ReqwestTransport::new(HostPolicy::Strict)?;
//!     let response = transport.execute_stream(request).await?;
//!     if !response.status().is_success() {
//!         return Err(format!("download returned HTTP {}", response.status()).into());
//!     }
//!     let mut body = response.into_body();
//!     while let Some(chunk) = body.next().await {
//!         output.write_all(&chunk?).await?;
//!     }
//!     Ok(())
//! }
//! ```

use crate::Secret;
use crate::client::Client;
use crate::error::Error;
use crate::types::{BucketId, BucketName, bucket::BucketRef};
use bytes::Bytes;
use serde::Deserialize;
use std::fmt;
use std::time::Duration;

/// A prefix-scoped bearer credential returned by B2. Expose it only when deliberately sharing it.
#[derive(Debug, Clone)]
pub struct DownloadToken(Secret<String>);
impl DownloadToken {
    /// Explicitly access the secret token.
    pub fn expose(&self) -> &String {
        self.0.expose()
    }
}
impl fmt::Display for DownloadToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A bearer credential URL granting access to a prefix, redacted when formatted.
#[derive(Debug, Clone)]
pub struct AuthorizedUrl(Secret<String>);
impl AuthorizedUrl {
    /// Explicitly access the URL, including its authorization token.
    pub fn expose(&self) -> &String {
        self.0.expose()
    }
}
impl fmt::Display for AuthorizedUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Native URL construction and temporary download authorization.
#[derive(Debug, Clone)]
pub struct UrlClient {
    client: Client,
}
impl UrlClient {
    pub(crate) fn new(client: Client) -> Self {
        Self { client }
    }

    /// Build an unauthenticated URL using the current session's validated download host.
    /// The returned string preserves `.` and `..`; callers must use a client that preserves the
    /// raw request path, because [URL parsers may normalize those segments](https://url.spec.whatwg.org/#path-state).
    /// See the module's raw-path sending recipe for a supported way to send it.
    pub fn download_url(&self, bucket: &BucketName, name: &str) -> Result<String, Error> {
        let name = crate::codec::encode_download_name(name)?;
        Ok(format!(
            "{}/file/{}/{}",
            self.client.download_base(),
            crate::codec::encode_info(bucket.as_str()),
            name
        ))
    }

    /// Build an unauthenticated file-ID download URL. Empty IDs are rejected.
    pub fn download_url_by_id(&self, file_id: &str) -> Result<String, Error> {
        if file_id.is_empty() {
            return Err(Error::invalid_config("file ID must not be empty"));
        }
        Ok(format!(
            "{}/b2api/v4/b2_download_file_by_id?fileId={}",
            self.client.download_base(),
            form(file_id)
        ))
    }

    /// Obtain a prefix-scoped bearer credential; holders may read all matching file names.
    /// B2 accepts 1–604,800 seconds. Zero and longer lifetimes below 1,000 days are sent for
    /// the service to reject; positive subsecond and 1,000-day-or-longer values are rejected locally.
    pub async fn auth_token(
        &self,
        bucket: &BucketId,
        prefix: &str,
        ttl: Duration,
    ) -> Result<DownloadToken, Error> {
        self.auth_token_with_disposition(bucket, prefix, ttl, None)
            .await
    }

    async fn auth_token_with_disposition(
        &self,
        bucket: &BucketId,
        prefix: &str,
        ttl: Duration,
        disposition: Option<&str>,
    ) -> Result<DownloadToken, Error> {
        let seconds = validate_ttl(ttl)?;
        let mut body = serde_json::json!({"bucketId": bucket, "fileNamePrefix": prefix, "validDurationInSeconds": seconds});
        if let Some(value) = disposition {
            body["b2ContentDisposition"] = value.into();
        }
        let response = self
            .client
            .send_api(
                "b2_get_download_authorization",
                Bytes::from(body.to_string()),
            )
            .await
            .map_err(Error::without_response_message)?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response).without_response_message());
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct TokenResponse {
            authorization_token: String,
        }
        let token: TokenResponse = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("invalid download authorization response"))?;
        Ok(DownloadToken(Secret::new(token.authorization_token)))
    }

    /// Obtain a prefix-scoped bearer credential URL; the entire name is the authorized prefix.
    /// The opaque bucket reference supplies the matched ID and name without a lookup.
    /// Obtain it via `Bucket::bucket_ref` from a create, list, get or update response, or via
    /// `Client::allowed_bucket_ref` for a named allowed bucket in the current session. Issuing the
    /// token requires `shareFiles`. An unrestricted key generally needs `listBuckets` to obtain a
    /// list/get response, or `writeBuckets` to update an already known ID; create also lists first
    /// and needs both capabilities. A restricted key with a named allowed bucket needs no extra
    /// bucket lookup or capability to obtain its reference. A reference may also be reused across
    /// clients.
    /// The URL also authorizes files whose names start with that prefix, not just this file.
    /// The returned string preserves `.` and `..`; use an HTTP client that does not normalize
    /// the path when sending it.
    pub async fn auth_url(
        &self,
        bucket: &BucketRef,
        name: &str,
        ttl: Duration,
        disposition: Option<&str>,
    ) -> Result<AuthorizedUrl, Error> {
        if disposition.is_some_and(|v| v.contains(['\r', '\n'])) {
            return Err(Error::invalid_config(
                "content disposition must not contain CR or LF",
            ));
        }
        // Validate before issuing a credential, then use the current host after any auth refresh.
        crate::codec::encode_download_name(name)?;
        let token = self
            .auth_token_with_disposition(bucket.id(), name, ttl, disposition)
            .await?;
        let url = self.download_url(bucket.name(), name)?;
        let mut url = format!("{url}?Authorization={}", form(token.expose()));
        if let Some(value) = disposition {
            url.push_str("&b2ContentDisposition=");
            url.push_str(&form(value));
        }
        Ok(AuthorizedUrl(Secret::new(url)))
    }
}

fn validate_ttl(ttl: Duration) -> Result<u64, Error> {
    if (ttl > Duration::ZERO && ttl < Duration::from_secs(1))
        || ttl >= Duration::from_secs(86_400_000)
    {
        return Err(Error::invalid_config(
            "duration must be zero or between one second and 1000 days",
        ));
    }
    Ok(ttl.as_secs())
}

fn form(value: &str) -> String {
    crate::codec::encode_info(value).replace("%20", "+")
}

#[cfg(test)]
#[path = "urls_native_download_tests.rs"]
mod urls_native_download_tests;
