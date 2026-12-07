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
`foundation/transport-auth` (R6, R8); this feature is the user-facing persistence capability built on it.
Parity target: blazer `b2/accountinfo.go` (`AccountInfoFile`, `NewAccountInfoFile`, `ErrInvalidAccountInfo`),
`b2/backend.go` (`authorizeAccount`, `usableCachedAuthData`, `reauthorizeAccount`) and `base/base.go` (`AuthData`).

**Evidence.** Verified live: the store round-tripped and cleared a live session, and a reopened
client successfully read the bucket. Saved-session wire format, host-policy rejections and exact
reauthorization counts remain offline coverage.
[Demo evidence](../../live-verification.md#client-behavior-and-inbound-webhooks).

## What it does
Provides a file-backed session store. With it, `Client::new` loads a valid cached session (token, endpoints,
part sizes, allowed scope) and skips `b2_authorize_account`; otherwise it authorizes and writes the new session.
After an expired-token 401 the stale file is cleared on a best-effort keyed basis, the client re-authorizes and the new session is written
back. Refresh persistence failures are reported as non-fatal warnings. Writes use atomic replace and private permissions.

## What it does not do
Does not store the application key (the caller supplies it again for reauthorization). Does not provide
encryption at rest, a keyring integration, or a custom-store implementation beyond the store trait. Does not
validate that a cached token is still live before use; the normal 401 refresh covers expiry. Does not lock across
processes: concurrent processes are last-writer-wins, and the atomic rename keeps each file whole. The on-disk
format is the SDK's own versioned JSON, not interchangeable with blazer's file.

## Limits & caveats
Async-only (tokio); file I/O runs on the blocking pool. Missing, corrupt, oversized (over 1 MiB) or incomplete
files cause a fresh authorize; genuine I/O errors (permissions, disk full, a file not mode 0600 or a parent
directory with group/other bits on POSIX) are returned during construction, not swallowed, and so is a failure to write the initial
session after authorizing. During refresh, clear or save failures are reported through `Client::take_persistence_warnings` while the refreshed session remains usable. The shared warning queue retains 64 records and reports an overflow count; callers must drain it. Keep the file and its parent directory private and out of source control, logs and
shared backups. The directory is created 0700 but an existing parent must already be private. This matches blazer `b2/accountinfo.go` at commit `cc4052204b1728ced3f93c9e512083383f984058` (parent and file checks on load); it is a breaking change from this SDK's earlier permissive cache. Use a dedicated 0700 parent and 0600 file. On
Windows, mode bits do not make the file private; use a protected user-profile directory. A caller that reads the
store directly sees `Invalid` for a corrupt or oversized file; `Client::new` treats it as a cache miss. Construction errors are returned per call. Refresh warnings are shared by clones of one client and atomically drained; separate clients do not share them.

## Requirements

- **R1.** A file-backed store MUST persist the key ID, account ID, token, `apiUrl`, `downloadUrl`, `s3ApiUrl`,
  `recommendedPartSize`, `absoluteMinimumPartSize` and the allowed buckets, prefix and capabilities as one JSON
  document with a `version` field, and MUST NOT persist the application key. (Blazer `AuthData` fields:
  `ApplicationKeyID, AccountID, AuthToken, APIURL, DownloadURL, S3URL, AbsMinPartSize, RecommendedPartSize,
  AllowedBuckets, AllowedPrefix, AllowedCapabilities`; the `version` field is a recommendation, blazer silent, unverified live.)
  — Verify: `file_store_never_writes_application_key` seeds a secret marker as the key and asserts the file
  bytes contain it 0 times; `round_trip_preserves_restricted_scope` for a key with a bucket and prefix.
- **R2.** `Client::new` with a store holding a complete session for the same key ID MUST NOT call
  `b2_authorize_account`. — Verify: `restart_reuses_session_without_authorize` (mock transport counts authorizes = 0).
- **R3.** With a missing file (or a missing parent directory), `Client::new` MUST authorize and write the session,
  creating the parent directory 0700. — Verify: `missing_file_authorizes_and_persists`.
- **R4.** Corrupt JSON, an incomplete session (any of key ID, account ID, token, the three URLs, or a part size
  missing/zero), or a file larger than 1 MiB MUST yield a fresh authorize and an overwritten file, not an error from
  `Client::new`. The store's `load` MUST report corrupt/oversized data as `SessionStoreError::Invalid` (the
  `ErrInvalidAccountInfo` analogue, distinct from I/O errors), and reads MUST be bounded (read at most 1 MiB + 1
  byte). A save larger than 1 MiB MUST fail and leave the existing file intact. — Verify:
  `corrupt_truncated_and_oversized_files_reauthorize`, `load_reports_invalid_for_corrupt_and_oversized`,
  `oversized_save_keeps_existing_file`.
- **R5.** Writes MUST be atomic: create a temp file in the same directory, set 0600 before writing, write, fsync,
  close, rename over the target, and remove the temp file on any failure. On POSIX the directory is created 0700.
  On Windows a rename that fails on a sharing violation is retried for up to 2 seconds (blazer `renameReplace`).
  — Verify: `write_is_atomic_and_private` (mode bits asserted on unix; an injected rename failure leaves the old
  file intact and no temp file behind).
- **R6.** On a 401-triggered refresh, attempt a best-effort keyed clear before reauthorizing, and save the new
  session afterward. A clear or save failure MUST be recorded in the shared, bounded `Client::take_persistence_warnings`
  side channel without blocking an otherwise successful refresh or operation. Install the freshly authorized session
  in memory before save; a failure remains observable even if the awaiting operation is cancelled. Missing,
  corrupt, or oversized cache data is a miss; an unidentifiable cache is not deleted by keyed clear. The check
  and removal are not atomic across processes; a racing writer can lose its cache, causing a later reauthorization,
  but a wrong-key session is never adopted. — Verify: `clear_failure_is_reported_without_blocking_refresh`,
  `save_failure_is_reported_without_blocking_refresh`, `both_failures_are_reported_in_order_across_clones`,
  `cancelled_clear_still_records_failure`, `cancelled_save_still_records_failure`,
  `clearing_a_different_key_keeps_the_cached_session`, `clearing_unidentifiable_cache_preserves_it_but_loose_file_is_error`,
  and `expired_token_clears_before_authorize_and_saves_after`.
- **R7.** A cached session whose key ID differs from the supplied key ID MUST be ignored (fresh authorize, file
  overwritten). Blazer behavior (`usableCachedAuthData`). — Verify: `other_key_id_session_is_ignored`.
- **R8.** Cached `apiUrl`, `downloadUrl` and `s3ApiUrl` MUST pass the foundation endpoint validation
  (`foundation/transport-auth` R6) before use; a session failing it MUST be discarded and re-authorized, and no
  token is sent to the rejected host. Blazer validates only the scheme of restored URLs (`validateServiceURL`);
  rejecting a non-allowlisted host such as a tampered file's is stricter than blazer (recommendation, blazer
  silent). — Verify: `tampered_endpoint_is_rejected_and_no_token_sent`.
- **R9.** Real I/O failures MUST surface as a typed error, MUST NOT be reported as corruption, and MUST NOT trigger
  a silent re-authorize: an unreadable file, an unwritable directory, a failure saving the fresh session, and (on
  POSIX) a session file whose mode is not exactly 0600 or a parent directory with any group/other permission bit.
  `Client::new` returns `ErrorKind::SessionStore` with the underlying `SessionStoreError` in the source chain. Refresh clear/save errors instead appear in the warning channel (R6). (Blazer `AuthData` and `write`: mode checks yield errors that do not match
  `ErrInvalidAccountInfo`, which `authorizeAccount` returns.) — Verify: `unwritable_dir_returns_io_error`,
  `loose_file_mode_is_error_not_miss`, `loose_parent_mode_is_error_not_miss`.
- **R10.** Concurrent clients on one path MUST never read a torn document (in-process: serialized store
  operations; cross-process: atomic rename). — Verify: `concurrent_writers_leave_valid_document` (N tasks
  write/read; every read parses or is cleanly absent).
- **R11.** The token MUST NOT appear in `Debug` output of the store or the stored session (redacting wrapper,
  as blazer's `AuthData.String/GoString/Format`). — Verify: `debug_of_session_hides_token`.

## Design

`SessionStore` has `load`, `save` and `clear` returning `Result`; existing custom store implementations must migrate. `FileStore` (also exported as `FileSessionStore`)
implements it over a caller-supplied path. `load` checks the parent directory and file modes (POSIX), reads at most
1 MiB + 1 byte, deserializes a versioned JSON struct and returns `Ok(None)` for a missing file or directory,
`Err(Invalid)` for a corrupt, unparseable or oversized document, and `Err(Io)` for any other failure. `Client::new`
treats `Ok(None)` and `Err(Invalid)` as a miss and returns every other error. `save` serializes, creates the parent
0700, writes a sibling temp file 0600, fsyncs and renames over the target. `Client::new` order: load, check key ID,
completeness and endpoint validation, adopt or authorize, then save. File work uses `spawn_blocking`. Only
unix has mode checks; Windows skips them (blazer parity).

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Never stores the application key | R1 |
| Corrupt/oversized/incomplete → fresh authorize; I/O errors observable | R4, R9 |
| Atomic replace, private permissions | R5, R9 |
| Cached endpoints validated | R8 |
| Safe with concurrent clients | R10 |
| Token not printed | R11 |

## Open questions from the intent

- Keyed clearing: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D5.
- Refresh persistence errors: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D6.

All resolved.
- Default path helper: caller supplies the path; no default location (blazer `NewAccountInfoFile(path)`). (R3)
- Key-ID binding: yes; the key ID is stored (not a secret) and compared. Blazer does this (`usableCachedAuthData`),
  so it is parity, not an addition. (R7)
- Size cap: 1 MiB, as blazer (`maxAccountInfoFileBytes`) and `foundation/transport-auth` R8. (R4)

## Areas of concern

1. The file holds a bearer token; if it leaks, the token is usable until it expires. Owner: Applied AI /
   security reviewer. Covered by R5, R9 and the caveats above; no encryption at rest in this version.
2. Adopting cached endpoints is a trust boundary (token exfiltration via a tampered file). Owner: Applied AI.
   Covered by R8.
3. A permission check that errors instead of re-authorizing can stop a client at start-up on a loosely-permissioned
   directory (blazer behaves the same). Owner: Applied AI. Covered by R9; the error names the path and the mode
   needed.
