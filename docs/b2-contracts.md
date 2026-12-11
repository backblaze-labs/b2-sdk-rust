---
type: reference
title: "B2 contracts"
description: "Facts about B2 behavior and SDK conventions the Rust SDK must get right, with the evidence for each."
status: active
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---
# B2 contracts

Facts about B2 behavior and SDK conventions the Rust SDK must get right, with the evidence for each.
Before you start, read the section for the area you are changing. Add to it when a review or a live run
teaches something new.

The B2 facts here are language-agnostic and were first established for blazer (the Go SDK); the capability
specs under `docs/product-specs/features/` re-verified them against blazer and fixed the Rust-side
requirements. Each entry says what is true, where it comes from, and the test that pins it in this crate.
Test names are the `Verify:` names in the cited spec; they are pinned by MockTransport fixture tests unless
noted (proptest, compile-fail, or live). A name not yet implemented is the contract for the test that must
exist when the capability lands.

Evidence kinds: **docs** (B2 API documentation), **reference** (`b2-sdk-python` or the `b2` CLI, pinned to a
commit), **blazer** (the Go SDK, the parity target the specs were checked against), **live** (observed
against B2, with the date), **simulator** (the in-crate simulator, see `client-simulator`). When two sources
disagree, keep both and say which one the Rust SDK follows and why. The Core SDKs page (§9) wins over blazer
for defaults.

## Deliberate differences from blazer

The specs chose these on purpose; do not "fix" them toward blazer.

| Area | blazer | Rust SDK | Why / spec |
| --- | --- | --- | --- |
| Space in a name | `url.QueryEscape`: `+` | `%20`, `/` kept literal | Core SDKs §9; `files-upload`, `urls-native-download` |
| `Retry-After` cap | 30s | clamp to 64s | Core SDKs §9; `foundation/errors-retries` R6 |
| Backoff | 500ms base, +/-1% jitter | 1s base, 64s cap, +/-10% jitter | `foundation/errors-retries` R5 |
| Try counts | 5 / 20 retries after the first attempt (6 / 21 tries) | 5 / 20 total tries | Core SDKs §9 |
| `Retry-After` scope | positive value on any status retries | honored only on 408, 429 and 5xx | `foundation/errors-retries` R6 |
| 401 handling | reauthorize on any 401 | reauthorize only for `expired_auth_token` or `bad_auth_token` | `foundation/transport-auth` R4 |
| Host validation | scheme only | `https`, port 443, documented B2 API, download, S3 and upload-pod host patterns, no redirects | `foundation/transport-auth` R6 |
| Upload threshold / part size | fixed `ChunkSize` 1e8 | recommended part size from authorize (100 MB if unknown), 5 MB floor | `files-upload`, `large-multipart` |
| Concurrent uploads default | 1 | 4, range 1 to 32 | `large-concurrent-parts` |
| Cancel on failure | opt-in `WithCancelOnError` | cancel the unfinished large file on every failure by default | `large-multipart` |
| List page size | 100 default | 1,000 default, 0 rejected, clamp to 10,000 | `files-list` |
| `b2_finish_large_file` retry | non-idempotent, no reconciliation | use the transfer budget for explicit retryable refusals and reconcile timeouts via `b2_get_file_info` | `foundation/errors-retries` R9 |
| Download by ID | one unranged, unverified request | shared `DownloadReader`: range, strict validation, SHA-1 | `files-download-by-id` |
| Unfinished large files in listing | filtered out | yielded as `Started` entries | `files-list` |

## SSE-C keys and identity

- The key bytes are secret; the key MD5 sent on the wire is a fingerprint of the key and is also kept out
  of logs and errors. Redact both in request and response headers and in JSON bodies, matching field names
  after JSON decoding (casing, nesting and escaped names such as `customerKey`), not by raw text. A
  parsed response drops a `customerKey` value if a server echoes it. spec: `enc-sse-c` R3, R5, R12; tests:
  `sse_c_canary_no_leak`, `redaction_matches_decoded_field_names`, `response_parse_drops_echoed_customer_key`.
- The key is exactly 32 bytes, and a zero-value key cannot exist. The SDK computes the headers itself
  (algorithm `AES256`, key in base64, key MD5 as base64 of the raw 16-byte digest), so a caller cannot send
  a mismatched digest. Key and key-MD5 header values are marked sensitive. spec: `enc-sse-c` R1, R2, R4;
  tests: `sse_c_key_length_enforced`, `sse_c_has_no_default` (compile-fail), `sse_c_headers_known_answer`,
  `sse_c_headers_marked_sensitive`.
- Wire placement differs by call. Upload, `b2_upload_part` and downloads (by name and by ID, GET and HEAD)
  use the three `X-Bz-Server-Side-Encryption-Customer-*` headers. `b2_start_large_file` sends a
  `serverSideEncryption` JSON object (`mode`, `algorithm`, `customerKey`, `customerKeyMd5`).
  `b2_copy_file` sends `sourceServerSideEncryption` and `destinationServerSideEncryption`. Native
  `b2_get_file_info` sends no key; metadata of an SSE-C file is read with a keyed HEAD download. spec:
  `enc-sse-c` R6, `files-metadata`; tests: `sse_c_wire_on_each_operation`, `get_file_info_sends_no_ssec`,
  `info_sends_no_sse_headers`.
- `sse_c_key_id` in file info is an optional label chosen by the caller, separate from the key and its
  MD5. Never derive a stored identifier from the key, and never reuse an ID for a different key. B2 cannot
  check a key against parts the SDK skips on resume, so a key-derived fingerprint or reused ID is unsafe.
  An upload rejects caller file info that carries `sse_c_key_id` (any letter case) with a conflicting value.
  reference: [b2sdk `setting.py`][PyEncryption]; spec: `enc-sse-c` R8; tests: `key_id_validation`,
  `key_id_never_key_derived`, `upload_rejects_conflicting_key_id_info`.
- A copy decrypts the source with the source key and encrypts the destination with the destination key.
  When the destination key has a different ID, the destination file info must carry the destination's
  `sse_c_key_id`, or drop the entry if the destination key has no ID; that needs `REPLACE` metadata with the
  source content type and info. reference: [b2sdk `copy_manager.py`][PyCopy]; blazer `prepareCopySSECMetadata`;
  spec: `enc-sse-c` R13, `files-server-side-copy`; tests: `copy_rekey_swaps_key_id`,
  `copy_rekey_without_destination_id_removes_entry`, `copy_sse_c_source_and_rekey_bodies`.
- SSE-C and SSE-B2 cannot be combined in one call. Supplying both fails locally with `InvalidConfig` and
  sends no request. An SSE-C key is per request: `Client`, bucket handles and object handles never retain
  one. Reading with no key or a wrong key surfaces B2's rejection classified and non-retryable; the SDK
  never retries without the headers. spec: `enc-sse-c` R7, R10, R11; tests: `sse_c_with_sse_b2_rejected`,
  `sse_c_default_rejected_at_compile_time` (compile-fail), `wrong_key_download_error_classified`.
- With SSE-C, custom file info plus name is limited to 2,048 bytes and at most 10 entries (including
  `sse_c_key_id`). SSE-C requests must use HTTPS, which host validation guarantees. spec: `enc-sse-c`;
  test: `upload_rejects_too_many_info_entries`.

## Encryption defaults and resume

- An omitted encryption setting means "use the bucket default"; it is not "no encryption". AES256 is the only
  algorithm, and SSE-B2/AES256 is the only value accepted as a bucket default. reference:
  [CLI `console_tool.py`][CLIEncryption]; spec: `enc-sse-b2`; tests: `algorithm_wire_string`,
  `upload_sends_sse_b2_header`, `sse_b2_and_sse_c_conflict_rejected`.
- Before a resumed large file reuses existing parts, verify its encryption mode, algorithm and key
  identity. When you cannot verify those values, refuse to resume. A matching name or matching part hashes is
  not enough. For SSE-C the unfinished file must report `SSE-C`/`AES256`, the supplied key must have an ID,
  the file's `sse_c_key_id` must equal it, and a reported key MD5 must match; an unfinished SSE-C file with
  no key supplied is refused. reference: [b2sdk `executor.py`][PyResume]; spec: `enc-sse-b2`,
  `enc-sse-c` R9, `large-resume`; tests: `resume_mismatched_encryption_rejected`,
  `resume_requires_same_key_id`, `resume_rejects_missing_key_id`, `resume_rejects_mismatched_key_md5`,
  `resume_rejects_ssec_file_without_key`.

## File info written by SDKs

- `large_file_sha1` is SDK-managed file info that must match the uploaded content. B2 returns
  `contentSha1: none` for a large file, so the whole-file checksum is `large_file_sha1` when present, and
  the SDK exposes that distinction rather than a fake SHA-1. It counts toward the 10-entry file-info limit.
  For a single-pass source with no supplied checksum it is omitted; a replayable source can be
  prehashed, including when its length is unknown (decisions.md §D7). reference: [b2sdk `emerger.py`][PySHA]; spec: `files-metadata`,
  `large-multipart`, `large-unbound-incremental`; tests: `large_file_sha1_distinct_from_content_sha1`,
  `large_file_sha1_verified_when_present`.
- `src_last_modified_millis` is the source file's modification time in milliseconds, set by uploads and
  used by sync. The upload timestamp is a different clock. reference: [b2sdk `file_version.py`][PyFileVersion];
  spec: `client-sync`; test: `sync_uploads_new_and_changed_files`.
- Values in file info are caller data and may be malformed (for example a non-numeric
  `src_last_modified_millis` written by another tool). A bad value fails only the operation on that file.
  Custom info is returned as the `fileInfo` map is delivered, with no decoding. spec: `client-sync`,
  `files-metadata`; test: `file_info_roundtrip_and_optional_fields`.
- Limits: file name at most 1,024 bytes of UTF-8; name plus all `X-Bz-Info-*` values at most 7,000 bytes
  (2,048 with SSE-C or Object Lock); at most 10 file-info entries including SDK-written ones. spec:
  `files-upload`; test: `upload_rejects_oversized_info`.

## Buckets

- `bucketType` values are `allPublic`, `allPrivate` and `snapshot`. `b2_delete_bucket` fails while the bucket
  holds any file version or unfinished large file. `b2_create_bucket` is idempotent on name, so a caller cannot
  tell whether its attributes were applied; the SDK reports whether the bucket already existed. `update` is
  last-writer-wins unless the caller passes `ifRevisionIs`. spec: `bucket-crud`.
- `b2_create_bucket` accepts `replicationConfiguration`, and create applies every field of the bucket
  attributes. docs: [b2_create_bucket][CreateBucket]; reference: b2sdk `create_bucket(replication=...)`,
  `b2 bucket create --replication`; spec: `bucket-crud`, `bucket-replication-config`.
- A configuration the key is not allowed to read comes back with `isClientAuthorizedToRead: false` and no
  value. That is hidden, not absent: never build a replacement from it. A partial update needs a readable
  existing configuration, or it errors rather than risk the other side. An empty configuration (no source,
  no destination) is rejected locally and never sent. spec: `bucket-replication-config`.
- The replication helper requires distinct source and destination buckets, rejects a rule beyond the
  source's limit of two before it writes anything, and orders the two non-atomic updates destination-first.
  Priority is 1 to 2147483647; the first rule defaults to 128, later rules to five above the highest
  existing priority, capped. spec: `bucket-replication-helper`.
- CORS rules, lifecycle rules and notification rules are replace-all: updating one rule means resending
  all of them, so read first. The service caps counts and sizes; the SDK surfaces the service error. A
  lifecycle rule deletes data irreversibly and on the service's schedule, so an update that succeeds has
  not necessarily deleted anything yet. spec: `bucket-cors`, `bucket-lifecycle`.
- A notification rule the service has suspended can only be deleted, not edited. The signing secret can come
  back on reads, so the type redacts it in `Debug`. The simulator stores and validates rules but does not
  deliver webhooks.
  spec: `bucket-notification-rules`.
- Default Object Lock retention applies only to files uploaded after it is set, and a per-file retention at
  upload overrides it. Object Lock cannot be enabled on a restricted bucket or one with a source replication
  configuration. Compliance retention cannot be shortened by anyone. spec: `bucket-default-lock`.

## Event notification webhooks

- The signature covers the exact raw body bytes; re-serialized JSON will not verify. The header
  `X-Bz-Event-Notification-Signature` carries exactly `v1=` plus 64 hex characters (hex case-insensitive,
  prefix case-sensitive, no whitespace, a single signature). Bodies over 1 MiB (1,048,576 bytes) are
  rejected; exactly 1 MiB is accepted. An empty secret is rejected. A valid signature proves origin, not
  freshness. docs: B2 event notifications; spec: `bucket-inbound-webhook`; tests: `verify_known_answer`,
  `verify_rejects_malformed_header`, `verify_rejects_mismatch`, `empty_secret_rejected`,
  `body_limit_boundary`.

## Uploads and SHA-1

- Required upload headers are `X-Bz-File-Name`, `X-Bz-Info-<k>`, `Content-Type`, an exact `Content-Length`,
  and `X-Bz-Content-Sha1`. B2 rejects chunked transfer encoding, so the length must be exact. A single
  request carries at most 5 GB. spec: `files-upload`; tests: `upload_sends_exact_content_length`,
  `upload_sha1_header_matches_body`.
- When the SHA-1 is unknown up front, `X-Bz-Content-Sha1: hex_digits_at_end` appends the digest after the
  body. Known-length single-pass multipart sources retain one part buffer and send its digest as trailing
  hex on each retry. Replayable sources prehash and reopen the part range on retry. Unknown-length streams
  remain buffered per chunk. spec: `files-upload`,
  `large-unbound-incremental`; tests: `hex_digits_at_end`, `stream_part_retry_from_buffer`.
- The file name is percent-encoded with `%20` for a space and `/` kept literal (blazer sends `+`). spec:
  `files-upload`; test: `upload_percent_encodes_name_with_space_and_unicode`.
- Upload URLs and tokens are single-purpose: one in-flight upload per URL. A non-replayable body is not
  retried automatically. spec: `files-upload`, `foundation/errors-retries` R8; test:
  `upload_non_replayable_body_fails_once`.
- The single-upload threshold defaults to the recommended part size from authorize (100 MB if unknown), with
  a 5 MB minimum; a file of exactly the part size is a single upload, not a one-part large file. spec:
  `files-upload`, `large-multipart`; test: `upload_threshold_boundary`.

## Retries and authorization

- Retryable: 408, 429, 500, 502, 503, 504 and transient network failures (DNS, connect, reset, timeout).
  Not retryable: 400, 403, `cap_exceeded`, `unauthorized`, checksum mismatch and invalid URL host. blazer
  `Action` has the same set. spec: `foundation/errors-retries` R3.
- Tries are 5 for API calls and 20 for uploads and downloads, counted per operation, with exponential
  backoff from 1s doubling to a 64s cap and +/-10% jitter. spec: `foundation/errors-retries` R5; test: a
  mock-clock sequence asserting exact try counts and the `[0.9, 1.1] * min(64s, 1s * 2^(n-1))` window.
- `Retry-After` is honored as sent by the server (integer seconds; an HTTP-date is accepted), clamped to 64s,
  and only on 408, 429 and 5xx. Test it as received on the wire, not as a mocked duration: `Retry-After: 3`
  sleeps 3s and `Retry-After: 3600` sleeps 64s. reference: [b2sdk `b2http.py`][PyHTTP]; spec:
  `foundation/errors-retries` R6.
- A failed upload gets a fresh upload URL (`b2_get_upload_url` or `b2_get_upload_part_url`, up to 5
  attempts) on 401 for the upload token, 408, 5xx, reset or a 400 that signals a bad upload URL, and never calls
  `b2_authorize_account` for it. A 429 sleeps and retries the same URL. On 408 and 5xx, honor `Retry-After` before fetching the next URL.
  Later parts keep using the new URL. spec: `foundation/errors-retries` R7.
- Non-idempotent calls are retried only on pre-transmission failures or an explicit 408, 429 or 503, never
  after a read timeout, 500, 502 or 504, because the outcome is unknown. The idempotent set is blazer's:
  authorize, the list calls, `b2_get_file_info`, downloads, the two get-upload-URL calls,
  `b2_get_download_authorization`, notification-rule get and set, `b2_copy_part`, and the legal-hold and
  retention updates. `b2_create_key`, `b2_hide_file`, `b2_create_bucket`, `b2_update_bucket`, `b2_delete_*`,
  `b2_start_large_file`, `b2_cancel_large_file` and `b2_copy_file` are not. An unknown method defaults to
  non-idempotent. spec: `foundation/errors-retries` R8.
- `b2_finish_large_file` is the one reconciled exception: on an ambiguous failure report success only if
  `b2_get_file_info` shows the file finalized, otherwise return the original error. spec:
  `foundation/errors-retries` R9.
- An expired or invalid token (401 `expired_auth_token` or `bad_auth_token`)
  triggers one reauthorization per operation. A 401 `unauthorized` or `access_denied` (a permission or lock
  refusal) does not, and a 403 does not. A second consecutive 401 is an error, and a 401 from
  `b2_authorize_account` itself is never re-logged-in. Simultaneous 401s share one reauthorization. There is
  no proactive expiry refresh. reference: [b2sdk `session.py`][PySession], [`exception.py`][PyErrors]; spec:
  `foundation/transport-auth` R4; test: 16 concurrent calls assert exactly 1 refresh and 16 retried
  successes.
- Endpoints adopted from an authorize response (`apiUrl`, `downloadUrl`, `uploadUrl`) are accepted only as
  `https` on port 443 with a documented B2 API (`api` or `apiNNN`), download (`fNNN`), S3 (`s3.<region>`), or upload-pod (`pod-NNN-NNNN-NN`) host, and redirects are disabled, so a token cannot
  be sent to a look-alike host. A saved session whose URLs fail the check is discarded. spec:
  `foundation/transport-auth` R6.

## Large files

- Parts are numbered 1 to 10000 with no gaps; a large file has 2 to 10,000 parts and is 5 MB to 10 TB.
  Every part except the last is at least the account's `absoluteMinimumPartSize` (5,000,000 bytes on B2) and
  at most 5 GB; the recommended part size comes from authorization. The in-crate simulator uses much smaller
  defaults for speed; only a realistic-limits profile proves a limit. spec: `large-multipart`; tests:
  `large_rejects_part_size_below_5mb`, `large_part_count_limits`, `large_part_sizes_non_final_minimum`.
- Start sends `bucketId`, `fileName`, `contentType` and `fileInfo`. Each part sends `X-Bz-Part-Number`, exact
  `Content-Length` and `X-Bz-Content-Sha1`. Finish sends `fileId` and `partSha1Array` ordered by part index,
  even when parts complete out of order. spec: `large-multipart`, `large-concurrent-parts`; tests:
  `large_start_sends_name_info_and_type`, `large_part_headers`, `large_finish_orders_part_sha1s`,
  `concurrent_out_of_order_completion_orders_finish`.
- Uncancelled unfinished large files keep billable parts, so cancel on every failure by default
  (`b2_cancel_large_file`). spec: `large-multipart`; test: `compose_cancels_on_error`,
  `concurrent_part_failure_aborts_siblings_and_cancels`.
- Concurrency is 1 to 32 (default 4). Peak buffered memory is `concurrency x part size`. Upload part URLs are
  not shared between in-flight parts. spec: `large-concurrent-parts`; tests: `concurrency_default_is_4`,
  `concurrency_peak_buffered_bytes_bounded`.
- Resume lists unfinished files by name prefix and keeps exact-name matches. None found starts a new large
  file; more than one is an error and nothing is cancelled. Parts are listed with `startPartNumber` and
  `nextPartNumber` until empty or 0. A listed part is skipped only if its SHA-1 equals the local chunk's,
  otherwise the upload fails; listed parts beyond the source's part count fail. Reopen the same input with
  the original part size. Explicit retention and legal-hold options must match the unfinished upload;
  omitted options preserve its settings. Resume verifies metadata from the unfinished-file listing because
  live B2 returned `404 not_found` for `b2_get_file_info` on an unfinished ID (2026-12-04, SDK rev `0bafefe`,
  demo live run; [#89](https://github.com/backblaze-labs/b2-sdk-rust/issues/89)).
  The in-crate simulator models this response. spec: `large-resume`;
  tests: `resume_off_starts_new_large_file`, `resume_paginates_list_parts`,
  `resume_uploads_only_missing_and_finishes_ordered`, `resume_rejects_lock_mismatch`.
- Local-directory sync never deletes remote-only names. It compares source modification time in
  whole milliseconds by default; other modes compare size or SHA-1, or skip existing names. A dry run
  sends no writes. Per-file errors retain partial results, and cooperative cancellation awaits bounded
  multipart cleanup; dropping the future can only schedule best-effort cleanup. Source paths are
  reopened relative to an anchored directory without following inner symlinks. spec: `client-sync`;
  tests: `sync_uploads_new_and_changed_files`, `sync_upload_concurrency_is_bounded`,
  `cooperative_cancellation_waits_for_multipart_cleanup`.
- Compose (mixed uploaded and ranged-copy parts): known sizes total at most 10 TB; copied ranges may
  overlap; a non-final copied part needs a range, and only the final part may copy a whole source. An
  uploaded part is spooled to a temp file, so disk bounds it. spec: `large-compose-mixed`; tests:
  `compose_part_count_bounds`, `compose_part_size_bounds`, `compose_calls_in_expected_order`.
- An unknown-length stream fails when part 10,001 would be reached; pick a part size for the expected
  maximum. A source read error is non-retryable, and a failed part retries from its buffered slab.
  spec: `large-unbound-incremental`; tests: `stream_exceeding_10000_parts_fails`,
  `stream_part_retry_from_buffer`.
- A single copy produces under 5 GB; B2 enforces it with `source_too_large`. A lost response on copy or
  finish can leave an extra version. spec: `files-server-side-copy`.

## Downloads and ranges

- Ask for stored bytes (`Accept-Encoding: identity`) and deliver a `Content-Encoding: gzip` response as
  stored bytes, not decoded. Decoding would make the returned bytes, `Content-Length` and SHA-1 disagree
  with what B2 stores. reference: b2sdk disables decompression too ([`b2http.py`][PyHTTP]); spec:
  `files-download-content`; test: `gzip_content_encoding_not_decoded`.
- A range of length 0 reads no bytes and sends no request. A negative length reads the remainder: at offset
  0 no `Range` header is sent, at offset > 0 `bytes=<offset>-` is sent. The `Range` reply is validated
  strictly, and a range past the end yields an empty stream. A missing or unparsable `Content-Length` is
  an error. spec: `files-download-content`; tests: `range_header_forms`,
  `range_validation_rejects_bad_replies`, `range_past_end_yields_empty_stream`.
- SHA-1 verification applies to whole-file reads. A large file has `contentSha1: none`, so use
  `large_file_sha1` from info; when neither exists, or the read was partial, verification is reported
  unavailable rather than passed. spec: `files-download-content`, `large-parallel-download`; tests:
  `large_file_sha1_verified_when_present`, `parallel_sha1_verified_in_order`.
- A mid-stream failure resumes at the byte offset reached; a 401 refreshes authorization once. spec:
  `files-download-content`; tests: `midstream_failure_resumes_at_offset`, `download_refreshes_once_on_401`.
- A file ID is immutable, so reads by ID return identical bytes until the version is deleted, after which
  they fail with 404. Hiding a name leaves the pinned version readable by ID. The visible version of a name
  can change between calls; pin by ID when that matters, and parallel downloads pin the version so a name
  change mid-read cannot mix versions. Remaining chunks of a deleted version fail with 404, never with bytes
  from another version. spec: `files-download-by-id`, `large-parallel-download`; test:
  `parallel_download_survives_name_change`.
- Parallel download peak memory is `concurrency x chunk size`, a chunk is delivered only once fully
  received, and any bad chunk range fails the whole download. spec: `large-parallel-download`; tests:
  `out_of_order_completion_yields_ordered_bytes`, `bad_chunk_range_fails_whole_download`.
- SSE-C downloads send the key on every request, including each parallel chunk. B2 does not keep keys.
  spec: `files-download-by-id`, `large-parallel-download`; tests: `sse_c_headers_sent_on_download`,
  `parallel_sends_sse_c_on_all_requests`.
- Download authorizations last 1 to 604,800 seconds (B2 enforces the one-week maximum); the SDK locally
  rejects a positive sub-second and any 1000-day-or-longer duration, and truncates fractional seconds. The
  token is a bearer credential. The key needs `shareFiles`. The object URL helper uses the full name as the
  prefix, so the token also covers any name starting with it (`a.txt.bak` for `a.txt`). spec:
  `urls-native-download`; tests: `auth_token_lifetime_table`, `auth_url_includes_token_and_disposition`.

## Listing

- A page can be shorter than requested while more results remain; only a null cursor ends the stream.
  `list_versions` follows both `nextFileName` and `nextFileId`. The requested size is clamped to 10,000 and
  B2 may clamp lower. spec: `files-list`; tests: `short_page_does_not_stop`,
  `list_versions_follows_both_cursor_fields`.
- `b2_list_file_names` omits names whose newest version is a hide marker, so a hidden name is not found by
  name. Use `b2_list_file_versions` to see markers, older versions and unfinished large files
  (`action: "start"`). spec: `files-list`, `files-metadata`.
- With a delimiter, folder entries are virtual (`action: "folder"`, `uploadTimestamp` 0, no file ID). They
  are not stored files and must never be passed to a delete. spec: `files-list`,
  `files-delete-version`; test: `delimiter_yields_folder_entries`.
- A by-name lookup names the current visible version only: a hidden, missing, empty or merely
  prefix-sharing name is not found. A hide marker is reachable only by ID, with state `hide`. spec:
  `files-metadata`; test: `state_enum_preserves_unknown`.
- Reveal reads the newest version of the exact name with one `b2_list_file_versions` call and deletes it
  with `b2_delete_file_version` only if its action is `hide`. A name whose newest version is an upload is
  left alone and reported as not hidden, not an error. Reveal is not atomic, so the delete targets the
  marker's file ID, and it never passes the governance bypass flag. spec: `files-hide`; tests:
  `reveal_deletes_newest_marker_only`, `reveal_noop_when_newest_is_upload`,
  `reveal_exact_name_not_prefix`.

## Object lock and deletion

- The bucket must have Object Lock enabled. Setting retention needs `writeFileRetentions` and legal hold
  needs `writeFileLegalHolds`; reading them back needs the matching `read*` capability. spec:
  `lock-per-file-retention`, `lock-legal-hold`.
- Retention timestamps are milliseconds since the Unix epoch. Extending retention is always allowed;
  shortening or clearing governance needs bypass; compliance can only be extended. Clearing sends a null
  mode and timestamp. The call sets absolute state, so repeating it is safe. spec: `lock-per-file-retention`;
  tests: `clear_retention_body_has_null_mode_and_timestamp`, `update_retention_response_parsing`.
- Retention and legal hold arrive in an `isClientAuthorizedToRead` envelope. When not authorized they are
  reported as unreadable, never as unset or off. spec: `files-metadata`, `lock-legal-hold`; test:
  `legal_hold_unauthorized_not_off`.
- A legal hold is independent of retention: turning it off does not end retention. A version that is both
  governance-retained and under legal hold still fails after bypass until the hold is off. spec:
  `lock-legal-hold`, `lock-bypass-governance`.
- `bypassGovernance` defaults to false: delete omits it unless set, while retention updates send
  an explicit boolean. Bypass needs the `bypassGovernance` capability. It applies to governance retention only; compliance retention or legal hold is refused even
  with the flag, and the SDK reports a permanent refusal without retrying. Bypass is destructive. spec:
  `files-delete-version`, `lock-bypass-governance`; tests: `bypass_off_by_default_on_when_set`,
  `delete_with_bypass_body_has_flag`, `bypass_without_capability_surfaces_unauthorized`.
- [Live Object Lock checks](product-specs/live-verification.md#object-lock-and-notifications) observed
  HTTP 401 `access_denied` for an unmarked governance delete and for attempts to delete compliance-retained
  and legally held versions with bypass. Shortening compliance retention returned HTTP 403
  `access_denied`. The SDK preserves these refusals and does not refresh the token.
- Deletion is permanent. Deleting a version that is already gone surfaces the server's not-found error
  classified, as observed in the live repeat-delete check. Prefix cleanup is the caller's loop; skip `Folder` entries.
  spec: `files-delete-version`; test: `delete_missing_version_not_found`.

## Application keys

- The secret is returned once on creation and listing never returns it; `Debug` and `Display` of a created
  key redact it. spec: `keys-crud`; tests: `list_has_no_secret_field`, `created_key_secret_canary`.
- A listing has no total count; the final batch can arrive with a null cursor, so process the last page. A
  key with no expiry has `expirationTimestamp` null, absent or `0`, mapped to `None`, never an epoch time.
  A positive sub-second and 1000-day-or-longer lifetime are rejected before any request. A `namePrefix`
  without a bucket scope is rejected locally. spec: `keys-crud`; tests: `list_follows_cursor_until_null`,
  `lifetime_valid_bounds`.
- Scope: `None` is account-wide access, `Some(vec![])` is rejected, empty and duplicate IDs are rejected.
  One bucket ID is sent as `bucketId` on the v3 endpoint, because a key minted by v4 is unusable by
  v3-only clients; several IDs use `bucketIds` on v4, and such a key works only against native API v4. A
  key scoped to a since-deleted bucket can list a stale ID. spec: `keys-multi-bucket`; tests:
  `single_id_downgrades_to_bucket_id`, `multi_ids_send_bucket_ids_array`, `empty_scope_rejected_sends_nothing`.

## What each kind of test proves

| Surface | Proves | Does not prove |
| --- | --- | --- |
| Type and proptest checks (pure functions, headers, redaction, limits) | The logic holds over many inputs | The request on the wire or how B2 answers |
| MockTransport fixture tests | The exact request built and how a recorded response is decoded | That B2 answers that way |
| In-crate simulator (`client-simulator`) | Behavior against a B2-shaped server | Behavior it does not model (cryptographic encryption, replication, notification delivery, CORS, lifecycle) |
| Live B2 | Real behavior on that date and account | Other accounts, regions or later B2 releases |

A check that did not run is **NOT RUN**, never PASS. Say in the PR which surfaces you used. Compile-fail
tests (`trybuild`) pin API shape, such as no `Default` and no `Serialize` on `SseCustomerKey`.

[PyEncryption]: https://github.com/Backblaze/b2-sdk-python/blob/17a6be766237899f8d807feab4102533085d0683/b2sdk/_internal/encryption/setting.py#L42-L232
[PyCopy]: https://github.com/Backblaze/b2-sdk-python/blob/17a6be766237899f8d807feab4102533085d0683/b2sdk/_internal/transfer/outbound/copy_manager.py#L199-L253
[PyResume]: https://github.com/Backblaze/b2-sdk-python/blob/17a6be766237899f8d807feab4102533085d0683/b2sdk/_internal/transfer/emerge/executor.py#L347-L410
[PySHA]: https://github.com/Backblaze/b2-sdk-python/blob/17a6be766237899f8d807feab4102533085d0683/b2sdk/_internal/transfer/emerge/emerger.py#L48-L69
[PyFileVersion]: https://github.com/Backblaze/b2-sdk-python/blob/17a6be766237899f8d807feab4102533085d0683/b2sdk/_internal/file_version.py#L84-L103
[PyHTTP]: https://github.com/Backblaze/b2-sdk-python/blob/17a6be766237899f8d807feab4102533085d0683/b2sdk/_internal/b2http.py#L575-L640
[PySession]: https://github.com/Backblaze/b2-sdk-python/blob/17a6be766237899f8d807feab4102533085d0683/b2sdk/_internal/session.py#L484-L498
[PyErrors]: https://github.com/Backblaze/b2-sdk-python/blob/17a6be766237899f8d807feab4102533085d0683/b2sdk/_internal/exception.py#L755-L776
[CLIEncryption]: https://github.com/Backblaze/B2_Command_Line_Tool/blob/685dc497f8bde0374dcaf5edcae0210d4dc9492b/b2/_internal/console_tool.py#L410-L463
[CreateBucket]: https://www.backblaze.com/apidocs/b2-create-bucket

## Public error classification (0.2.0)

Invalid constructor arguments and invalid file names return the root `Error` with
`ErrorKind::InvalidConfig`. Malformed SHA-1 wire values return `ErrorKind::Serialization`.
`CoreError` has been folded into `Error`; the public conversion and naming rules are in
[public-api-conventions.md](public-api-conventions.md).
Pinned by `tests/api_conventions.rs::foundation_errors_use_root_classification`.
