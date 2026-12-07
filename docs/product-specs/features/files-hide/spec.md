---
type: Spec
title: "Hiding and revealing files"
description: "Numbered requirements and design for b2_hide_file and the reveal operation that removes the newest hide marker."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-hide/intent.md
---

# Spec: Hiding and revealing files
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `files.hide`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: single-marker hide/reveal and repeat-hide refusal. The missing-name
hide, concurrent removal and exact-name neighbor cases remain offline coverage.
[Demo evidence](../../live-verification.md#hide-backfill).

## What it does
`hide` calls `b2_hide_file` for a bucket and file name, creating a hide marker as the newest version of
that name; older versions stay intact. `reveal` removes the newest hide marker for a name, restoring the
previous version to visibility, does nothing to a name whose newest version is an uploaded file, and
returns a not-found error for a name with no versions.

## What it does not do
Hide is not a delete: no data is removed and storage is still billed (permanent removal is
`files-delete-version`). No bulk hide or reveal; no hiding by file ID (B2 hides by name); no change to
retention or legal hold (`lock-per-file-retention`, `lock-legal-hold`); no listing (`files-list`); no
retry policy (`foundation/errors-retries`).

## Limits & caveats
`b2_hide_file` takes `bucketId` and `fileName` and responds with `fileId`, `uploadTimestamp` and `action`
(blazer `b2types.HideFileRequest/Response`; blazer fills the name from the request, and this SDK uses the
response `fileName` when present, else the request name). A second consecutive hide of the same name
returns HTTP 400 `already_hidden` and creates no additional marker. The SDK surfaces that service
error. Reveal reads the newest version of the exact name with one
`b2_list_file_versions` call (`bucketId`, `prefix = name`, `startFileName = name`, `maxFileCount = 1`) and
deletes it with `b2_delete_file_version` only if its action is `hide`. Blazer `Bucket.Reveal` lists with
`prefix` only and takes the first entry whose name equals `name`; versions sort newest first within a name,
so both reads see the same entry, and the first entry not equal to `name` ends the search. A name whose
newest version is an upload is left untouched and reported as `Revealed::NotHidden`, not an error, matching
blazer (`Reveal` returns nil); a name with no versions yields a classified not-found error, also matching
blazer. Reveal is not atomic: a
concurrent upload or hide between the read and the delete can change the newest version, so the delete
targets the marker's file ID (and name). Treating a vanished marker as already revealed is a
recommendation: blazer `Reveal` returns the delete error unchanged. B2's delete endpoint reports a missing version as HTTP 400 with code `file_not_present`; treat that specific response as a vanished marker, not every HTTP 400. A hide marker under
Object Lock is a normal version; deleting it needs the same capabilities as any version (see
`files-delete-version`); blazer is silent on lock behavior for markers. Reveal never passes the governance
bypass flag (blazer `Reveal` calls `obj.Delete(ctx)` with no options).

## Requirements

- **R1.** `hide(bucket, name)` MUST send `b2_hide_file` with `bucketId` and `fileName` and return the
  marker's `fileId`, `fileName` (response value, else the request name), `action: "hide"` and
  `uploadTimestamp`. — Verify:
  `hide_sends_expected_body_and_parses_marker` against a verbatim v4 fixture.
- **R2.** `hide` MUST NOT issue any delete or modify older versions. — Verify: `hide_issues_only_hide_call`
  (mock records exactly one request).
- **R3.** `reveal(bucket, name)` MUST delete the newest version of the exact name if and only if its
  action is `hide`, using its `fileId` and `fileName`, with no `bypassGovernance`. — Verify: `reveal_deletes_newest_marker_only`.
- **R4.** `reveal` on a name whose newest version is an upload MUST send no delete and return
  `NotHidden`. — Verify: `reveal_noop_when_newest_is_upload`.
- **R5.** `reveal` MUST match the exact name, not a prefix: a different name sharing the prefix MUST NOT
  be affected. — Verify: `reveal_exact_name_not_prefix`.
- **R6.** If the latest version is already a hide marker, `hide` MUST surface B2 HTTP 400
  `already_hidden` without treating it as success. `reveal` MUST still remove at most one
  marker per call if a listing contains multiple markers. — Verify: [live verification](../../live-verification.md#hide-backfill)
  covers the consecutive hide refusal and single-marker reveal. `reveal_removes_one_of_two_markers`
  uses a synthetic listing to cover the defensive multiple-marker case.
- **R7.** If the marker disappears between the read and the delete (not-found on delete), `reveal` MUST
  return success as already revealed (recommendation, blazer returns the error). — Verify: `reveal_tolerates_concurrent_removal`.
- **R8.** Hiding a name that does not exist MUST surface the server's classified error rather than
  succeeding silently (recommendation, blazer silent, unverified live: its `Object.Hide` resolves the object first and
  raw `HideFile` forwards the server result). — Verify: `hide_missing_name_error_classified`.
- **R9.** An expired-token 401 MUST refresh once through the shared gate for both hide and reveal. —
  Verify: `hide_refreshes_once_on_expired_token`.
- **R10.** Futures MUST be `Send` and result types `#[non_exhaustive]`. — Verify: compile-time
  `assert_send` test inside `tokio::spawn`.
- **R11.** `reveal` on a name with no versions (the first listed entry is absent or a different name) MUST
  return a classified not-found error and send no delete. — Verify: `reveal_absent_name_not_found` (source:
  blazer `Bucket.Reveal`).

## Design

`Files::hide(BucketId, name)` is one POST over the authorized session. `Files::reveal(BucketId, name)`
composes two existing calls: a bounded read via the `files-list` version path to find the newest version of
the exact name, then an internal `b2_delete_file_version` request on the marker's `fileId`, with no bypass flag. The delete primitive is also exposed by `files-delete-version`. The marker is recognized by the `FileEntry::HideMarker` variant from `files-list`, never by
string comparison in this module. The returned `Revealed` enum has `Removed` and `NotHidden`; an absent name is `Err(NotFound)`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Hide deletes nothing | R2 |
| Reveal never removes a real upload | R3, R4, R5 |
| Object Lock compatible | hide is a new version; marker delete rules in `files-delete-version` |
| Offline unit-testable | all requirements via the `HttpTransport` mock |

## Open questions from the intent

- Reveal on an uploaded newest version: resolved — returns `NotHidden`, no error; source blazer
  `Bucket.Reveal`. (R4)
- Reveal on an absent name: resolved — not-found error; source blazer. (R11)
- Repeat hide: B2 rejects it with HTTP 400 `already_hidden`. See R6.

## Areas of concern

1. Reveal is a read-then-delete and can race with writers; deleting an upload by mistake would be data
   loss. Owner: Applied AI. Covered by R3, R4 (marker-only guard) and R7.
2. Users equating hide with delete: documentation must be explicit. Owner: Applied AI. Covered by the
   "does not do" and caveats sections.
