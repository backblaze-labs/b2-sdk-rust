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

## What it does
`hide` calls `b2_hide_file` for a bucket and file name, creating a hide marker as the newest version of
that name; older versions stay intact. `reveal` removes the newest hide marker for a name, restoring the
previous version to visibility, and does nothing to a name whose newest version is an uploaded file.

## What it does not do
Hide is not a delete: no data is removed and storage is still billed (permanent removal is
`files-delete-version`). No bulk hide or reveal; no hiding by file ID (B2 hides by name); no change to
retention or legal hold (`lock-per-file-retention`, `lock-legal-hold`); no listing (`files-list`); no
retry policy (`foundation/errors-retries`).

## Limits & caveats
`b2_hide_file` takes `bucketId` and `fileName`. Hiding an already-hidden name adds another marker. Reveal
inspects the newest version of the exact name with `b2_list_file_versions` (`startFileName = name`,
`prefix = name`, `maxFileCount` small) and deletes it with `b2_delete_file_version` only if its action is
`hide`. A name whose newest version is an upload is left untouched and reported as `Revealed::NotHidden`,
not an error, matching Go `Bucket.Reveal`, which does not delete a current upload. Reveal is not atomic: a
concurrent upload or hide between the read and the delete can change the newest version, so the delete
targets the marker's file ID and a vanished marker is treated as already revealed. A hide marker under
Object Lock is a normal version; deleting it needs the same capabilities as any version (see
`files-delete-version`).

## Requirements

- **R1.** `hide(bucket, name)` MUST send `b2_hide_file` with `bucketId` and `fileName` and return the
  marker's `fileId`, `fileName`, `action: "hide"` and `uploadTimestamp`. — Verify:
  `hide_sends_expected_body_and_parses_marker` against a verbatim v4 fixture.
- **R2.** `hide` MUST NOT issue any delete or modify older versions. — Verify: `hide_issues_only_hide_call`
  (mock records exactly one request).
- **R3.** `reveal(bucket, name)` MUST delete the newest version of the exact name if and only if its
  action is `hide`, using its `fileId`. — Verify: `reveal_deletes_newest_marker_only`.
- **R4.** `reveal` on a name whose newest version is an upload MUST send no delete and return
  `NotHidden`. — Verify: `reveal_noop_when_newest_is_upload`.
- **R5.** `reveal` MUST match the exact name, not a prefix: a different name sharing the prefix MUST NOT
  be affected. — Verify: `reveal_exact_name_not_prefix`.
- **R6.** `reveal` MUST remove only one marker per call; if two stacked markers exist, one remains. —
  Verify: `reveal_removes_one_of_two_markers`.
- **R7.** If the marker disappears between the read and the delete (not-found on delete), `reveal` MUST
  return success as already revealed. — Verify: `reveal_tolerates_concurrent_removal`.
- **R8.** Hiding a name that does not exist MUST surface the server's classified error rather than
  succeeding silently. — Verify: `hide_missing_name_error_classified`.
- **R9.** An expired-token 401 MUST refresh once through the shared gate for both hide and reveal. —
  Verify: `hide_refreshes_once_on_expired_token`.
- **R10.** Futures MUST be `Send` and result types `#[non_exhaustive]`. — Verify: compile-time
  `assert_send` test inside `tokio::spawn`.

## Design

`Files::hide(BucketId, name)` is one POST over the authorized session. `Files::reveal(BucketId, name)`
composes two existing calls: a bounded read via the `files-list` version path to find the newest version of
the exact name, then `Files::delete_version` from `files-delete-version` on the marker's `fileId`, with no
bypass flag. The marker is recognized by the `FileEntry::HideMarker` variant from `files-list`, never by
string comparison in this module. The returned `Revealed` enum has `Removed` and `NotHidden`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Hide deletes nothing | R2 |
| Reveal never removes a real upload | R3, R4, R5 |
| Object Lock compatible | hide is a new version; marker delete rules in `files-delete-version` |
| Offline unit-testable | all requirements via the `HttpTransport` mock |

## Open questions from the intent

- Reveal on an uploaded newest version: resolved — returns `NotHidden`, no error. (R4)
- Repeat hide: resolved — adds another marker; documented. (Limits & caveats)

## Areas of concern

1. Reveal is a read-then-delete and can race with writers; deleting an upload by mistake would be data
   loss. Owner: Applied AI. Covered by R3, R4 (marker-only guard) and R7.
2. Users equating hide with delete: documentation must be explicit. Owner: Applied AI. Covered by the
   "does not do" and caveats sections.
