---
type: Decision
title: "Threat model: credentials and secrets"
description: "Assets, threats and controls for application keys, tokens, SSE-C keys and endpoint validation."
status: active
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---
# Threat model: credentials and secrets

Requirement numbers (`R#`) refer to the specs named in each section. Test names are the ones the specs
pin; where a spec describes a test without naming it, the description is quoted.

- Transport and authorization: [transport-auth spec](../product-specs/foundation/transport-auth/spec.md)
- SSE-C: [enc-sse-c spec](../product-specs/features/enc-sse-c/spec.md)
- SSE-B2: [enc-sse-b2 spec](../product-specs/features/enc-sse-b2/spec.md)

## Assets

| Asset | Where it lives | Sensitivity |
| --- | --- | --- |
| Application key (secret) and key ID | Passed to `Client::new`; sent once as HTTP Basic auth to `b2_authorize_account` | Secret (key), identifier (key ID) |
| Authorization token | `AuthSession`, shared across cloned `Client` handles; optionally the session store | Secret |
| Upload and download tokens | Per-request headers | Secret |
| SSE-C customer key | Caller-supplied per request; held in `SseCustomerKey` for the call | Secret |
| SSE-C key MD5 | Derived from the key; sent as a header or JSON field | Secret (a fingerprint of the key) |
| `sse_c_key_id` | Caller label stored as visible file info | Not secret |
| Cached endpoints (`apiUrl`, `downloadUrl`, upload URLs) | `AuthSession` and the session store | Integrity-critical: a wrong host receives the token |

SSE-B2 involves no caller-held secret: B2 holds the keys, and reading an SSE-B2 file needs no key
(enc-sse-b2 spec, "Limits & caveats"). It is relevant here only because mixing it with SSE-C is rejected
locally.

## Threats and controls

### T1. Credential leak through logs, traces, formatting or errors

A single `{:?}` on a request, session or error that embeds a raw secret would expose it. This is the
dominant risk named in both specs ("Areas of concern").

| Control | Requirement | Pinning test |
| --- | --- | --- |
| Credentials, tokens and the application key use a redacting wrapper type. They never appear in `Debug`, `Display`, error strings or `tracing`. | transport-auth R5 | Canary test: seeds a secret marker, triggers every error variant and `{:?}`/`{}` formatting, asserts the marker count is 0 |
| The `Authorization` header is marked sensitive (`HeaderValue::set_sensitive(true)`). | transport-auth R5 | Same canary test |
| Request and response diagnostics redact header values and JSON fields by decoded name (any name containing `customerkey` once lowercased with `-` and `_` removed), at any nesting depth and after unescaping. | enc-sse-c R12 | `redaction_matches_decoded_field_names` |
| A server-echoed `customerKey` is dropped during response parsing. | enc-sse-c R12 | `response_parse_drops_echoed_customer_key` |

### T2. SSE-C key and fingerprint exposure

| Control | Requirement | Pinning test |
| --- | --- | --- |
| The key is held in `secrecy::SecretBox<[u8; 32]>` and zeroized on drop. The type has no `Serialize`, no `Display`, no derived `Debug`, and no `Default`. | enc-sse-c R1, R3 | `sse_c_has_no_default`, `sse_c_not_serializable` (compile-fail) |
| The manual `Debug` prints `SseCustomerKey([REDACTED])` and omits the key ID so the impl stays uniform. | enc-sse-c R3 | `sse_c_debug_is_redacted` |
| The key and key-MD5 header values are `set_sensitive(true)` on every request that carries them. | enc-sse-c R4 | `sse_c_headers_marked_sensitive` |
| The key MD5 is treated as a secret: redacted exactly like the key in `Debug`, `Display`, errors, `tracing` and the mock transport log. The base64, hex and MD5 forms must occur zero times. The MD5 reported by a resume listing is crate-private with a redacting `Debug`. | enc-sse-c R5, R9 | `sse_c_canary_no_leak` |
| Length is enforced (exactly 32 bytes) without echoing the input on failure. | enc-sse-c R1 | `sse_c_key_length_enforced` |
| The base64 form is built in a `Zeroizing<String>` and dropped once the header or body value exists. `md-5` is isolated to one module and used as a protocol checksum, not key derivation. | enc-sse-c Design | Review and module isolation; no dedicated test |
| The SDK never stores the key. It is per request and never retained by `Client`, a bucket handle or an object handle. B2 does not keep it either, so a lost key is unrecoverable by design. | enc-sse-c R11 | `sse_c_default_rejected_at_compile_time` (compile-fail) |
| Native `b2_get_file_info` sends no key headers, which avoids a needless carrier of the secret. | enc-sse-c R6 | `get_file_info_sends_no_ssec` |
| An SSE-C key combined with SSE-B2 fails locally and sends nothing. | enc-sse-c R7, enc-sse-b2 R4 | `sse_c_with_sse_b2_rejected`, `sse_b2_and_sse_c_conflict_rejected` |

The `sse_c_key_id` is a caller label, visible as file info (`sse_c_key_id`), and is never derived from the
key (enc-sse-c R8). `KeyId::new` rejects an empty string, control characters (including CR/LF) and any value
equal to the key's own base64, hex, MD5-base64 or MD5-hex form. The SDK offers no API that derives it.
Pinning tests: `key_id_validation`, `key_id_never_key_derived`. Deriving an ID from key material would
publish a fingerprint of the key as plain metadata, and a reused ID makes a wrong-key resume undetectable
(enc-sse-c R9, `resume_requires_same_key_id`).

### T3. Token sent to an attacker-controlled host (SSRF and token exfiltration)

An authorize response, an upload-URL response or a cached session can name an arbitrary endpoint. Following
it sends the token, and for SSE-C the key headers, to that host. The specs treat host validation as a
security boundary (transport-auth "Areas of concern" 2).

| Control | Requirement | Pinning test |
| --- | --- | --- |
| Every endpoint adopted from an authorize response (`apiUrl`, `downloadUrl`, later `uploadUrl`) must be `https` on port 443 with a host ending in `.backblazeb2.com` or equal to `api.backblazeb2.com`. Userinfo URLs and look-alikes are rejected. | transport-auth R6 | Injects `http://...`, a userinfo URL and `https://backblazeb2.com.attacker.tld`; asserts a non-followed `InvalidUrlHost` error with zero token leak |
| HTTP redirects are disabled, so a 302 cannot move the token to another host. | transport-auth R6 | Same test, with a 302 redirect |
| The allowlist is overridable only through a `danger_`-prefixed builder method, for the local simulator. It also permits `http` and non-443 ports, so it must not be used against real B2. It is not a cargo feature. | transport-auth R6 and open questions | Covered by the R6 test for the default path; the override is exercised by the simulator |
| SSE-C requests rely on this validation for HTTPS (enc-sse-c "Limits & caveats"). | enc-sse-c | Inherited from transport-auth R6 |

The rule is stricter than blazer, which checks only the scheme. This is deliberate (transport-auth R6).

### T4. Tampered or stale cached endpoint or session

A writable session file lets an attacker plant an endpoint that would receive the token, or exhaust memory
with an oversized file.

| Control | Requirement | Pinning test |
| --- | --- | --- |
| Cached endpoints go through the same validation as fresh ones. A saved session whose URLs fail validation is discarded and re-authorized. | transport-auth R6 | Covered by the R6 host-validation test; no restored-session test is named |
| The store holds token, endpoints and part sizes, never the application key. | transport-auth R8 | Round-trip test: writes a session with the file store and constructs a new client without an authorize call |
| A missing, corrupt or oversized (over 1 MiB) file is a cache miss, not an error, and triggers a clean reauthorize. A cached session is reused only for the same `ApplicationKeyId` with all required fields present. | transport-auth R8 | Corrupt-file test: asserts a clean reauthorize |
| The file is written by atomic replace with private permissions, and its parent directory is created private (0700 on Unix). | transport-auth R8, Design | Not named in the spec |

## Residual risks and gaps

- Callers can still log data outside the SDK's control, such as their own copy of a key or a token. The
  wrapper types prevent accidental formatting, not deliberate exposure.
- A permissive custom `HttpTransport` supplied by the caller is outside the allowlist; the caller owns what
  it logs.
- Private file permissions on Windows may not enforce a private directory ACL. The specs do not address
  Windows, so this is unverified. Use a private profile directory.
- A token in a URL or header can be logged by infrastructure outside the SDK, such as proxies. Share tokens
  only as long as their lifetime allows.
- The specs are `draft`. Controls marked "no dedicated test" or "not named in the spec" above have no pinned
  test yet and should be given one when the foundation lands.
