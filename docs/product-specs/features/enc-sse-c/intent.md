---
type: Intent
title: "SSE-C customer-key server-side encryption"
description: "Customer-provided 32-byte key encryption on upload, download, copy and file info, with a redacted key type."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: SSE-C customer-key server-side encryption
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Some workloads must hold their own encryption keys. With SSE-C the caller supplies a 32-byte key on every
request that reads or writes the file, and B2 does not keep it: losing the key loses the data. The wire form
is three headers (`X-Bz-Server-Side-Encryption-Customer-Algorithm: AES256`, base64 key, base64 MD5 of the
key) on uploads, upload parts, downloads and HEAD requests; `b2_start_large_file` and `b2_copy_file` carry the
same material in a JSON `serverSideEncryption` / `sourceServerSideEncryption` /
`destinationServerSideEncryption` object (`mode: "SSE-C"`, `algorithm`, `customerKey`, `customerKeyMd5`). The Go SDK provides
`NewSSECKey`/`NewSSECKeyWithID`, whose formatters redact the key. In Rust, the key is the most sensitive
value the SDK touches after the application key and must not reach logs, `Debug` output or error strings.

## Proposed outcome
An `SseCustomerKey` type constructed from exactly 32 bytes that computes the base64 key and base64 MD5
headers itself, redacts everywhere it can print, zeroizes on drop, and carries an optional opaque stable
key ID (a caller-chosen label, never derived from the key) stored in file info for large-file resume. It is
accepted by upload, download, copy and file-info (HEAD) calls, and its headers are marked sensitive.

## Affected users and APIs
- Callers who manage their own keys.
- Upload (`b2_upload_file` and `b2_upload_part` by headers, `b2_start_large_file` by body), download (by name
  and by ID, GET and HEAD, by headers), `b2_copy_file` (source and destination keys, by body). Native
  `b2_get_file_info` takes no key; metadata of an SSE-C file is read with a keyed HEAD download.
  `b2_copy_part` and Compose output are out of scope (blazer has no SSE-C there).
- The `sse_c_key_id` file-info entry.

## Constraints
- Key material never appears in `Debug`, `Display`, errors, logs or tracing; headers are marked sensitive;
  memory is zeroized on drop (repo secret-redaction convention, as in `foundation/transport-auth` R5).
- MD5 here is a protocol checksum, not key derivation.
- SSE-C and SSE-B2 in one call is an error; SSE-C keys cannot be a client-wide default.
- Async (tokio + reqwest), Native API `/b2api/v4/`.

## Open questions
All resolved; each is restated as a decision in the spec.
- Crate for the secret wrapper and MD5. Resolved: `secrecy` and `zeroize` (already the repo's secret
  convention) and `md-5` isolated to the one constructor, as a protocol checksum (blazer uses `crypto/md5`
  the same way, `b2/ssec.go`).
- Whether the key ID is validated. Resolved: blazer imposes no format (`b2/ssec.go` `NewSSECKeyWithID` accepts
  any string; empty means no ID and no resume). Rust: the ID is optional and caller-chosen; an empty string and
  control characters (including CR/LF) are rejected, there is no separate length cap (the file-info budget of
  2,048 bytes with SSE-C bounds it), and the SDK never derives it from the key. This SDK validation is unverified live and is consistent with `docs/b2-contracts.md` "SSE-C keys and identity".
- Whether `b2_copy_part` takes a key. Resolved: no; blazer's `CopyPartRequest` has no encryption fields and
  Compose has no SSE-C option.
