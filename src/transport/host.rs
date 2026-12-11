//! Host validation for every B2 endpoint the SDK adopts (R6).
//!
//! A token is a bearer credential: if the SDK ever sends it to a host it does not control, the token
//! leaks. So every URL taken from configuration or an authorize response (`apiUrl`, `downloadUrl`,
//! and later `uploadUrl`) is checked to be `https` on port 443, with a host that is
//! a documented B2 API, download, S3 or upload hostname, and with no userinfo. This is stricter than
//! blazer (scheme-only) by design. A development-only host override relaxes it for the simulator,
//! whose URLs are `http://b2sim.invalid`.

use crate::error::Error;
use http::Uri;

/// How strictly an adopted endpoint URL is validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPolicy {
    /// Production: `https`, port 443, no userinfo or redirects; accepts only
    /// `api.backblazeb2.com`, `apiNNN.backblazeb2.com`, `fNNN.backblazeb2.com`,
    /// `s3.backblazeb2.com`, `s3.{us-west|us-east|eu-central|ca-east}-NNN.backblazeb2.com`,
    /// and `pod-NNN-NNNN-NN.backblaze.com`. Other Backblaze-owned subdomains are not accepted.
    Strict,
    /// Simulator only: also permits `http` and non-443 ports and any host.
    #[cfg_attr(docsrs, doc(cfg(feature = "simulator")))]
    #[cfg(any(debug_assertions, feature = "simulator"))]
    Danger,
}

/// The native API and S3 endpoints returned by authorization, and upload pods.
fn trusted_endpoint(host: &str) -> bool {
    let numbered = |prefix: &str, suffix: &str| {
        host.strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
            .is_some_and(|digits| digits.len() == 3 && digits.bytes().all(|b| b.is_ascii_digit()))
    };
    host == "api.backblazeb2.com"
        || host == "s3.backblazeb2.com"
        || numbered("api", ".backblazeb2.com")
        || numbered("f", ".backblazeb2.com")
        || host
            .strip_prefix("s3.")
            .and_then(|rest| rest.strip_suffix(".backblazeb2.com"))
            .is_some_and(|region| {
                region.rsplit_once('-').is_some_and(|(location, cluster)| {
                    matches!(location, "us-west" | "us-east" | "eu-central" | "ca-east")
                        && cluster.len() == 3
                        && cluster.bytes().all(|b| b.is_ascii_digit())
                })
            })
        || host
            .strip_prefix("pod-")
            .and_then(|rest| rest.strip_suffix(".backblaze.com"))
            .is_some_and(|pod| {
                pod.split('-').count() == 3
                    && pod.split('-').zip([3, 4, 2]).all(|(part, len)| {
                        part.len() == len && part.bytes().all(|b| b.is_ascii_digit())
                    })
            })
}

/// Validates `url` against `policy`, returning the parsed [`Uri`] on success.
///
/// On failure the returned [`crate::ErrorKind::InvalidUrlHost`] includes the endpoint for diagnostics, with signed query credentials redacted.
pub(crate) fn validate(url: &str, policy: HostPolicy) -> Result<Uri, Error> {
    let uri: Uri = url.parse().map_err(|_| {
        Error::invalid_url_host(format!(
            "not a valid endpoint URL: {}",
            crate::secret::redact_url(url)
        ))
    })?;

    // Userinfo (`user:pass@host`) is rejected under either policy: it is never part of a B2 endpoint
    // and is a classic way to disguise the real host.
    let authority = uri.authority().ok_or_else(|| {
        Error::invalid_url_host(format!(
            "endpoint URL has no host: {}",
            crate::secret::redact_url(url)
        ))
    })?;
    if authority.as_str().contains('@') {
        return Err(Error::invalid_url_host(format!(
            "URL must not contain userinfo: {}",
            crate::secret::redact_url(url)
        )));
    }

    let host = uri.host().ok_or_else(|| {
        Error::invalid_url_host(format!(
            "endpoint URL has no host: {}",
            crate::secret::redact_url(url)
        ))
    })?;

    #[cfg(any(debug_assertions, feature = "simulator"))]
    if policy == HostPolicy::Danger {
        return Ok(uri);
    }
    #[cfg(not(any(debug_assertions, feature = "simulator")))]
    let _ = policy;

    match uri.scheme_str() {
        Some("https") => {}
        _ => {
            return Err(Error::invalid_url_host(format!(
                "scheme must be https: {}",
                crate::secret::redact_url(url)
            )));
        }
    }
    let normalized_host = host.to_ascii_lowercase();
    if !trusted_endpoint(&normalized_host) {
        return Err(Error::invalid_url_host(format!(
            "host is not a Backblaze endpoint: {}",
            crate::secret::redact_url(url)
        )));
    }
    // Inspect the raw authority: `port_u16()` returns None for malformed or out-of-range
    // explicit ports, which must not be mistaken for an absent port.
    if let Some((_, port)) = authority.as_str().rsplit_once(':')
        && (!port.bytes().all(|byte| byte.is_ascii_digit()) || port.parse::<u16>() != Ok(443))
    {
        return Err(Error::invalid_url_host(format!(
            "port must be 443: {}",
            crate::secret::redact_url(url)
        )));
    }
    Ok(uri)
}
