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
key), and the same headers are needed to download, copy and read file info. The Go SDK provides
`NewSSECKey`/`NewSSECKeyWithID`, whose formatters redact the key. In Rust, the key is the most sensitive
value the SDK touches after the application key and must not reach logs, `Debug` output or error strings.

## Proposed outcome
An `SseCustomerKey` type constructed from exactly 32 bytes that computes the base64 key and base64 MD5
headers itself, redacts everywhere it can print, zeroizes on drop, and carries an optional opaque stable
key ID stored in file info for large-file resume. It is accepted by upload, download, copy and file-info
calls, and its headers are marked sensitive.

## Affected users and APIs
- Callers who manage their own keys.
- Upload (`b2_upload_file`, `b2_upload_part`, `b2_start_large_file`), download (by name and by ID),
  `b2_copy_file` / `b2_copy_part` (source and destination keys), `b2_get_file_info`.
- The `sse_c_key_id` file-info entry.

## Constraints
- Key material never appears in `Debug`, `Display`, errors, logs or tracing; headers are marked sensitive;
  memory is zeroized on drop (repo secret-redaction convention, as in `foundation/transport-auth` R5).
- MD5 here is a protocol checksum, not key derivation.
- SSE-C and SSE-B2 in one call is an error; SSE-C keys cannot be a client-wide default.
- Async (tokio + reqwest), Native API `/b2api/v4/`.

## Open questions
- Crate for the secret wrapper and MD5. Recommended: `secrecy` and `zeroize` (already the repo's secret
  convention) and `md-5` isolated to the one constructor. Resolved in the spec.
- Whether the key ID is validated for charset. Recommended: non-empty, bounded length, no CR/LF. Resolved
  in the spec.
