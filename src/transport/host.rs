//! Host validation for every B2 endpoint the SDK adopts (R6).
//!
//! A token is a bearer credential: if the SDK ever sends it to a host it does not control, the token
//! leaks. So every URL taken from configuration or an authorize response (`apiUrl`, `downloadUrl`,
//! and later `uploadUrl`) is checked to be `https` on port 443, with a host that is
//! `backblazeb2.com` or `backblaze.com`, or a subdomain of either, and with no userinfo. This is stricter than
//! blazer (scheme-only) by design. A [`HostPolicy::Danger`] relaxes it for the in-crate simulator,
//! whose URLs are `http://b2sim.invalid`.

use crate::error::Error;
use http::Uri;

/// How strictly an adopted endpoint URL is validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPolicy {
    /// Production: `https`, port 443, Backblaze-owned domains, no userinfo, no redirects.
    Strict,
    /// Simulator only: also permits `http` and non-443 ports and any host.
    Danger,
}

/// Backblaze-owned domains adopted endpoints may use, including their subdomains.
const TRUSTED_DOMAINS: &[&str] = &["backblazeb2.com", "backblaze.com"];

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
    let normalized_host = host.to_ascii_lowercase();
    if !TRUSTED_DOMAINS.iter().any(|domain| {
        normalized_host == *domain
            || normalized_host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    }) {
        return Err(Error::invalid_url_host(format!(
            "host {host} is not a Backblaze endpoint: {}",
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
    fn resolved_backblaze_domains_accept_trusted_hosts_and_reject_lookalikes() {
        for trusted in [
            "https://backblazeb2.com/path",
            "https://f000.backblazeb2.com/path",
            "https://backblaze.com/path",
            "https://pod-000-1000-00.backblaze.com/path",
            "https://pod-000-1000-00.backblaze.com:443/path",
        ] {
            assert!(
                validate(trusted, HostPolicy::Strict).is_ok(),
                "expected trusted host: {trusted}"
            );
        }
        for untrusted in [
            "http://pod-000-1000-00.backblaze.com/path",
            "https://user:secret@pod-000-1000-00.backblaze.com/path",
            "https://pod.backblaze.com.evil.com/path",
            "https://notbackblaze.com/path",
            "https://backblazeb2.com.evil.com/path",
            "https://pod-000-1000-00.backblaze.com:8443/path",
            "https://pod-000-1000-00.backblaze.com:65536/path",
            "https://pod-000-1000-00.backblaze.com:notaport/path",
        ] {
            assert!(
                validate(untrusted, HostPolicy::Strict).is_err(),
                "expected rejection: {untrusted}"
            );
        }
    }

    #[test]
    fn host_matching_is_case_insensitive_and_rejects_mixed_case_lookalikes() {
        for trusted in [
            "https://API000.BackblazeB2.com/path",
            "https://Pod-000.BACKBLAZE.COM/path",
        ] {
            assert!(
                validate(trusted, HostPolicy::Strict).is_ok(),
                "expected trusted host: {trusted}"
            );
        }
        for untrusted in [
            "https://Evil.COM/BackblazeB2.com",
            "https://NotBackblaze.COM/path",
        ] {
            assert!(
                validate(untrusted, HostPolicy::Strict).is_err(),
                "expected rejection: {untrusted}"
            );
        }
    }

    #[test]
    fn strict_host_rejects_invalid_explicit_ports() {
        for url in [
            "https://api.backblazeb2.com:65536/path",
            "https://api.backblazeb2.com:notaport/path",
            "https://api.backblazeb2.com:+443/path",
        ] {
            assert!(
                validate(url, HostPolicy::Strict).is_err(),
                "expected rejection: {url}"
            );
        }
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
