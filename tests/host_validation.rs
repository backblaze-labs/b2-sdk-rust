use b2_sdk::transport::host::{HostPolicy, validate};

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
