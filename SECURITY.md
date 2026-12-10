# Security Policy

Security-response owner: Backblaze Security. Repository security-review owner: @goanpeca.

## Supported Versions

No release has been published yet. Once releases exist, the latest minor release line receives
security fixes; earlier releases are not patched in place, so upgrade to the newest version. See
[`RELEASE.md`](RELEASE.md).

| Version | Supported |
|---|---|
| Latest minor | Yes |
| Older releases | No |

## Reporting a Vulnerability

**Do not file a public GitHub issue for a security vulnerability.**

Instead, report it privately via GitHub Security Advisories:

1. Go to the [Security tab](https://github.com/backblaze-labs/b2-sdk-rust/security/advisories/new) of this repository
2. Click **Report a vulnerability**
3. Provide a clear description, the affected version, reproduction steps, and impact assessment

You can also email **security@backblaze.com** if you cannot use GitHub Security Advisories.

## What to expect

- Acknowledgement within 3 business days
- Initial assessment within 7 business days
- Coordinated disclosure once a fix is available, shipped as a patch release with a `Security` changelog
  entry, a GitHub security advisory and, where it applies, a RustSec advisory

Per the release process, a security fix ships as its own release and is never combined with a breaking change — see [RELEASE.md](RELEASE.md).

## Scope

In scope:

- Credential-handling flaws in the crate: application keys, authorization tokens or SSE-C keys exposed in
  logs, `Debug` output, errors or to unintended hosts
- Transport flaws: TLS verification bypassed, or requests sent outside the key's bucket or prefix scope
- Denial of service reachable through the public API, such as unbounded retries, unbounded memory growth
  or task leaks triggered by server responses
- Memory-safety issues (the crate forbids `unsafe`; a dependency's unsoundness reachable through our API
  is in scope)

Out of scope:

- Vulnerabilities in the Backblaze B2 service itself — report those to Backblaze directly
- Misuse of credentials by the calling application, such as embedding a master key in client code
- Issues requiring root or local access on the machine running the application

## Security-relevant areas

- **Credentials**: application keys are sent only to the B2 authorize endpoint; the authorization token
  returned is held in memory and sent in the `Authorization` header. Types holding secrets redact them in
  `Debug`.
- **SSE-C keys**: customer-provided encryption keys travel in request headers and bodies and are not
  persisted. If you log requests, redact both headers and bodies.
- **Transport**: all B2 API traffic uses HTTPS. Certificate verification failures are never retried.
- **Tests and CI**: live tests read `B2_APPLICATION_KEY_ID` and `B2_APPLICATION_KEY` from the
  environment; CI keeps them in repository secrets, never in the repo.

## Best practices for users

- Use application keys scoped to specific buckets, prefixes and capabilities.
- Never embed an application key in code shipped to end users; issue download authorizations from a
  backend instead.
- Rotate application keys regularly.
- Use SSE-B2 or SSE-C for encryption at rest, and Object Lock for compliance-sensitive data.
