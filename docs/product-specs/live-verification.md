---
type: reference
title: "Live B2 verification by capability"
description: "Observed behavior and coverage limits from the Rust SDK demo live verification."
status: active
owner: team:applied-ai
---

# Live B2 verification by capability

Source: local `rust-sdk-demo`, commit `abeb6d2f3e64093aa73193b9dc996806027a7751`,
`docs/live-findings.md` and `docs/live-verification-overview.md`. The demo used an isolated
SDK checkout at `4605252d992ae70b975785b2c46d73e92e76bb94`. The checks below apply to the
observed cases at that revision. Wire shape, request counts, fault injection, and checks run
locally while the demo was in live mode are identified separately from service observations.

## Files and native URLs

| Capability | Recorded evidence (L1) |
| --- | --- |
| `files-upload` | Disposable upload returned the expected metadata and verified SHA-1. Prefix cleanup passed. Replay and injected upload failures were outside the live check. |
| `files-metadata` | Raw `b2_get_file_info` returned HTTP 404 `not_found` for an unfinished upload. This is reflected in the current spec following #111. |
| `files-download-content`, `files-download-by-id` | Exact bytes, ranges, metadata, version pinning by ID, and missing-object handling. Injected stream failures, corruption and retry behavior remain offline coverage. |
| `files-delete-version` | Exact older-version deletion, newer version preserved, and repeat deletion classified as not found. Object Lock cases ran in L5. |
| `files-list` | Prefix-scoped emptiness, pagination, order, grouping and version counts. Request counts remain offline coverage. |
| `urls-native-download` | Live native URL checks, including B2 accepting quoted content disposition and rejecting the unquoted form. URL serialization assertions run locally. |

## Encryption and copy

| Capability | Recorded evidence (L2 and backfill) |
| --- | --- |
| `enc-sse-b2` | AES256 echoed in upload/download data. Plaintext, SHA-1 and length matched. Explicit SSE-B2 on copy was outside the live check. |
| `enc-sse-c` | Plaintext, length, SHA-1 and echoed encryption headers matched. A re-keyed copy adopted the destination label, accepted the destination key and refused the source key (#50). The no-destination-label case, header redaction and exact wire shape remain offline coverage. |
| `files-server-side-copy` | Default copy preserved bytes and source metadata. Replacement with new or empty metadata and the first byte of a ranged copy matched. The isolated `copy_part` wire and digest check remains offline. |

## Multipart and parallel transfers

| Capability | Recorded evidence (L3) |
| --- | --- |
| `large-multipart` | The first listed part was 50,000,000 bytes with the expected digest. The complete object reported `contentSha1: none` and the expected `large_file_sha1`. Download verified every byte. |
| `large-concurrent-parts` | Concurrency two returned every byte in order with a verified whole-file digest. The concurrency cap, aborts and retries remain offline coverage. |
| `large-resume` | The seeded part matched length and digest. A changed source was refused and the original upload completed using the restored source. |
| `large-unbound-incremental` | A single-pass upload of unknown length round-tripped all bytes. Whole-file SHA-1 was absent and verification was reported unavailable. Limit and retry cases remain offline coverage. |
| `large-parallel-download` | Zero-byte and multipart downloads passed. Multipart download preserved byte order and verified the stored digest. |
| `large-compose-mixed` | Upload–copy–upload preserved order, short tail, length and whole-file digest. |

## Bucket settings and keys

| Capability | Recorded evidence (L4 and keys retest) |
| --- | --- |
| `bucket-crud` | Created private/public buckets and confirmed repeated create returns the existing bucket and keeps its attributes. Verified filtered reads, keep/clear updates, stale revision conflict and deletion. Create-race behavior and exact request shapes remain offline coverage. |
| `bucket-cors` | Create/get, two-rule replacement, keep/clear and max age zero. Local malformed-rule and duplicate checks passed in the live-mode run. |
| `bucket-lifecycle` | Configured rule intervals and keep/replace/clear round trips. Local interval validation ran in live mode. Actual lifecycle execution was outside the live check. |
| `bucket-default-lock` | The request used `defaultRetention: {"mode":null}`. The response and a fresh read confirmed the default was removed and Object Lock stayed enabled (#49). Governance days and compliance years passed. Zero duration was rejected locally in live mode. |
| `bucket-replication-config`, `bucket-replication-helper` | Fresh buckets accepted source rules and destination key mappings. Fresh reads matched. Repeating setup preserved one rule and its mapping. Exact merge/request behavior and replication payload delivery were outside the live check. |
| `keys-crud` | Create/list/delete and exact cleanup succeeded. Repeat delete of a revoked key returned 200. A never-issued ID returned HTTP 400 `bad_request` with “application key does not exist.” At the live-tested revision the SDK missed the classification (#108). Current main includes the correction from #110, covered offline. |
| `keys-multi-bucket` | Created and listed a key with both bucket IDs and the expected prefix. Duplicate scope IDs were rejected locally in the live-mode run. |

## Client behavior and inbound webhooks

| Capability | Recorded evidence (L4) |
| --- | --- |
| `client-progress` | Upload and download progress was monotonic and reached terminal `(5, 5)`. Panic containment, callback behavior on forced cancellation, and retry-induced updates remain offline coverage. |
| `client-auth-persistence` | A private session store round-tripped a live session. A reopened client read the configured bucket and clearing removed the stored session. Reauthorization counts and fault cases remain offline coverage. |
| `bucket-inbound-webhook` | 21 local signature and event vectors also ran in live mode. End-to-end webhook delivery was outside the run. |
| `client-simulator`, `client-sync` | The live run did not exercise these capabilities directly. The simulator is an offline transport. The sync helper was covered separately in simulator mode. |

## Object Lock and notifications

| Operation | Recorded evidence (L5) |
| --- | --- |
| Per-file retention | Governance set, extend, and clear with explicit bypass passed. Shortening compliance retention with bypass returned HTTP 403 `access_denied` in both the SDK and raw `b2_update_file_retention` check. Compliance remained in effect. |
| Legal hold | Setting, reading, and releasing a hold passed. Delete without bypass while a hold was active returned HTTP 401 `access_denied` in the SDK and raw calls. |
| Governance bypass | Deletion under governance without bypass returned HTTP 401 `access_denied`. Explicit bypass allowed that deletion. Compliance and legal hold each refused deletion with bypass, returning HTTP 401 `access_denied` in SDK and raw `b2_delete_file_version` calls (#51). Exact denial codes for a key without the bypass capability were outside this run. |
| Notification rule configuration | Created, read, updated and cleared a disabled webhook rule on a dedicated bucket. Empty and duplicate rule names were rejected by local validation in the live-mode run. End-to-end delivery, lock contention and concurrent rule updates were outside the live checks. |

## Hide backfill

A single hide preserved the original version, and one reveal restored it. A second consecutive
hide on an already-hidden name returned HTTP 400 `already_hidden` from the typed SDK and a raw
`b2_hide_file` request. In the raw repro the first request returned HTTP 200 with `action: "hide"`.
The demo retained the old stacking assertion and recorded its failure. A synthetic listing with
multiple hide markers can still exercise the SDK's defensive one-marker-per-reveal behavior.
