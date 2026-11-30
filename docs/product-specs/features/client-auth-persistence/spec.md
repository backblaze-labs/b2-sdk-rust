---
type: Spec
title: "Persist authorization across restarts"
description: "Numbered requirements and design for the file-backed session store that reuses authorization across process restarts."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/client-auth-persistence/intent.md
---

# Spec: Persist authorization across restarts
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `client.auth_persistence`.
The session-store mechanism (trait, in-memory default, refresh gate) is specified in
`foundation/transport-auth` (R8); this feature is the user-facing persistence capability built on it.

## What it does
Provides a file-backed session store. With it, `Client::new` loads a valid cached session (token, endpoints,
part sizes) and skips `b2_authorize_account`; otherwise it authorizes and writes the new session. A session
refreshed after an expired-token 401 is written back. Writes use atomic replace and private permissions.

## What it does not do
Does not store the application key (the caller supplies it again for reauthorization). Does not provide
encryption at rest, a keyring integration, or a custom-store implementation beyond the store trait. Does not
validate that a cached token is still live before use; the normal 401 refresh covers expiry.

## Limits & caveats
Async-only (tokio); file I/O runs on the blocking pool. Missing, corrupt, oversized (cap 64 KiB) or incomplete
files cause a fresh authorize; genuine I/O errors (permissions, disk full) are returned, not swallowed. Keep the
file and its parent directory private and out of source control, logs and shared backups. On Windows, mode bits
do not make the file private; use a protected user-profile directory. A store shared across clients can show
another client's most recent error; use separate store instances for per-client error isolation.

## Requirements

- **R1.** A file-backed store MUST persist the token, `apiUrl`, `downloadUrl`, `recommendedPartSize`,
  `absoluteMinimumPartSize` and the key ID, as one JSON document, and MUST NOT persist the application key.
  — Verify: `file_store_never_writes_application_key` seeds a secret marker as the key and asserts the file
  bytes contain it 0 times.
- **R2.** `Client::new` with a store holding a valid session for the same key ID MUST NOT call
  `b2_authorize_account`. — Verify: `restart_reuses_session_without_authorize` (mock transport counts authorizes = 0).
- **R3.** With a missing file, `Client::new` MUST authorize and write the session. — Verify:
  `missing_file_authorizes_and_persists`.
- **R4.** Corrupt JSON, incomplete fields, or a file larger than 64 KiB MUST yield a fresh authorize and an
  overwritten file, not an error. — Verify: `corrupt_truncated_and_oversized_files_reauthorize`.
- **R5.** Writes MUST be atomic (write temp file in the same directory, fsync, rename) and on POSIX create the file
  0600 and the directory 0700. — Verify: `write_is_atomic_and_private` (mode bits asserted on unix; a crash-injection
  test shows the old file survives an interrupted write).
- **R6.** A session refreshed by the 401 path MUST be written back so the next process starts with the new token.
  — Verify: `refresh_updates_store`.
- **R7.** A cached session whose key ID differs from the supplied key ID MUST be ignored. — Verify:
  `other_key_id_session_is_ignored`.
- **R8.** Cached `apiUrl` and `downloadUrl` MUST pass the foundation host validation before use; a tampered file
  pointing at a non-allowlisted host MUST trigger a fresh authorize and send no token to that host. — Verify:
  `tampered_endpoint_is_rejected_and_no_token_sent`.
- **R9.** Real I/O failures (unwritable directory) MUST surface as a typed error from the store and MUST NOT be
  reported as corruption. — Verify: `unwritable_dir_returns_io_error`.
- **R10.** Concurrent clients on one path MUST never read a torn document. — Verify:
  `concurrent_writers_leave_valid_document` (N tasks write/read; every read parses or is cleanly absent).

## Design

`SessionStore` (trait, defined in `foundation/transport-auth`) has `load`, `save` and `clear`. `FileSessionStore`
implements it over a caller-supplied path. `load` reads with a size cap, deserializes a versioned JSON struct
(`version`, `key_id`, `token`, endpoints, part sizes) and maps any parse or shape failure to
`Ok(None)` (treated as absent), while I/O errors other than not-found return `Err`. `save` serializes, writes a
sibling temp file with restrictive permissions, fsyncs, and renames over the target. The token field uses the
redacting wrapper so a `Debug` of the store never prints it. `Client::new` order: load, check key ID and host
validation, adopt or authorize, then save. File work uses `spawn_blocking`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Never stores the application key | R1 |
| Corrupt/oversized/incomplete → fresh authorize; I/O errors observable | R4, R9 |
| Atomic replace, private permissions | R5 |
| Cached endpoints validated | R8 |
| Safe with concurrent clients | R10 |

## Open questions from the intent

- Default path helper: resolved — caller supplies the path (as Blazer's `AccountInfoFile`). (R3)
- Key-ID binding: resolved — the key ID is stored (it is not a secret) and compared. (R7)

## Areas of concern

1. The file holds a bearer token; if it leaks, the token is usable until it expires. Owner: Applied AI /
   security reviewer. Mitigated by R5 and the caveats above; no encryption at rest in this version.
2. Adopting cached endpoints is a trust boundary (token exfiltration via a tampered file). Owner: Applied AI.
   Covered by R8.
