//! Host validation for every B2 endpoint the SDK adopts (R6).
//!
//! A token is a bearer credential: if the SDK ever sends it to a host it does not control, the token
//! leaks. So every URL taken from configuration or an authorize response (`apiUrl`, `downloadUrl`,
//! and later `uploadUrl`) is checked to be `https` on port 443, with a host that is
//! `api.backblazeb2.com` or ends in `.backblazeb2.com`, and with no userinfo. This is stricter than
//! blazer (scheme-only) by design. A [`HostPolicy::Danger`] relaxes it for the in-crate simulator,
//! whose URLs are `http://b2sim.invalid`.

use crate::error::Error;
use http::Uri;

/// How strictly an adopted endpoint URL is validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPolicy {
    /// Production: `https`, port 443, `*.backblazeb2.com`, no userinfo, no redirects.
    Strict,
    /// Simulator only: also permits `http` and non-443 ports and any host.
    Danger,
}

/// The apex host adopted endpoints must match exactly.
const APEX: &str = "api.backblazeb2.com";
/// The suffix (with leading dot) adopted endpoints may end with.
const SUFFIX: &str = ".backblazeb2.com";

/// Validates `url` against `policy`, returning the parsed [`Uri`] on success.
///
/// On failure the returned [`crate::ErrorKind::InvalidUrlHost`] includes the endpoint for diagnostics, with signed query credentials redacted.
pub fn validate(url: &str, policy: HostPolicy) -> Result<Uri, Error> {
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

    if policy == HostPolicy::Danger {
        return Ok(uri);
    }

    match uri.scheme_str() {
        Some("https") => {}
        _ => {
            return Err(Error::invalid_url_host(format!(
                "scheme must be https: {}",
                crate::secret::redact_url(url)
            )));
        }
    }
    if let Some(port) = uri.port_u16()
        && port != 443
    {
        return Err(Error::invalid_url_host(format!(
            "port must be 443: {}",
            crate::secret::redact_url(url)
        )));
    }
    if host != APEX && !host.ends_with(SUFFIX) {
        return Err(Error::invalid_url_host(format!(
            "host {host} is not a backblazeb2.com endpoint: {}",
            crate::secret::redact_url(url)
        )));
    }
    Ok(uri)
}

#[cfg(test)]
mod tests {
    use super::{HostPolicy, validate};

    #[test]
    fn accepts_backblaze_https() {
        assert!(validate("https://api000.backblazeb2.com", HostPolicy::Strict).is_ok());
        assert!(validate("https://f000.backblazeb2.com/file/x", HostPolicy::Strict).is_ok());
        assert!(validate("https://api.backblazeb2.com", HostPolicy::Strict).is_ok());
        assert!(validate("https://api000.backblazeb2.com:443", HostPolicy::Strict).is_ok());
    }

    #[test]
    fn rejects_http_and_userinfo_and_lookalikes() {
        for bad in [
            "http://api000.backblazeb2.com",
            "https://user:pass@api000.backblazeb2.com",
            "https://backblazeb2.com.attacker.tld",
            "https://evil.com/backblazeb2.com",
            "https://xbackblazeb2.com",
            "https://api000.backblazeb2.com:8443",
        ] {
            assert!(
                validate(bad, HostPolicy::Strict).is_err(),
                "should reject {bad}"
            );
        }
    }

    #[test]
    fn danger_allows_simulator_url_but_still_blocks_userinfo() {
        assert!(validate("http://b2sim.invalid", HostPolicy::Danger).is_ok());
        assert!(validate("https://user:pass@b2sim.invalid", HostPolicy::Danger).is_err());
    }
}
