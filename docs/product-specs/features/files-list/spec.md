---
type: Spec
title: "Listing file names and versions"
description: "Numbered requirements and design for the lazy file-name and file-version streams and cursor pagination."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-list/intent.md
---

# Spec: Listing file names and versions
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `files.list`.

## What it does
Streams file entries from `b2_list_file_names` (the current visible version per name) and
`b2_list_file_versions` (all versions, including hide markers). Both are lazy `Stream`s that request one
page at a time, follow the server cursor (`nextFileName`, plus `nextFileId` for versions) and stop only
when the cursor is null. Supports `prefix`, `delimiter` and page size (default 1,000).

## What it does not do
No unfinished-large-file listing (that belongs to the large-upload capabilities); no bulk delete or
"delete all" helper (see `files-delete-version`); no client-side filtering or sorting beyond what B2
returns; no listing of buckets or keys (`bucket-crud`, `keys-crud`); no retry policy (that is
`foundation/errors-retries`).

## Limits & caveats
A page can be shorter than the requested size while more results remain, so a short page MUST NOT end the
stream; only a null cursor does. With a delimiter, folder entries are virtual (`action: "folder"`) and are
not stored files, so they MUST NOT be passed to a delete. `list_names` omits names whose newest version is
a hide marker; use `list_versions` to see markers and older versions (see `files-hide`). The server limits
`maxFileCount` per call; a larger requested size is clamped by B2, not by the SDK. Dropping the stream
simply stops requesting further pages; there is no server-side cursor state to release. Mirrors Go
`Bucket.List`, `ListPrefix`, `ListDelimiter`, `ListPageSize`, `ListHidden`.

## Requirements

- **R1.** `list_names` MUST send `b2_list_file_names` with `bucketId`, `maxFileCount`, and optional
  `prefix`, `delimiter` and `startFileName`, and yield entries in server order. — Verify:
  `list_names_request_and_order` against a verbatim v4 fixture.
- **R2.** `list_versions` MUST send `b2_list_file_versions` and follow both `nextFileName` and
  `nextFileId`. — Verify: `list_versions_follows_both_cursor_fields`.
- **R3.** The stream MUST stop only when the cursor is null and MUST continue after a short page. —
  Verify: `short_page_does_not_stop` (pages of 3, 1, 2 entries with non-null cursors, then null) asserts
  all 6 yielded and 4 requests made.
- **R4.** The stream MUST be lazy: requesting the next page only when the consumer polls past the current
  one, and issuing no request after the stream is dropped. — Verify: `stream_is_lazy_and_drop_stops` counts
  mock requests after taking 1 item and after dropping.
- **R5.** The default page size MUST be 1,000 and overridable; a zero page size MUST fail locally. —
  Verify: `default_page_size_1000_and_zero_rejected`.
- **R6.** With a delimiter, folder entries MUST be distinguishable from stored files by type, and the
  folder type MUST NOT carry a file ID. — Verify: `delimiter_yields_folder_entries`.
- **R7.** `list_versions` MUST expose hide markers as their own variant (`action: "hide"`) and uploaded
  versions as another, with unknown actions preserved in a catch-all variant. — Verify:
  `versions_expose_hide_and_unknown_action`.
- **R8.** A mid-stream error MUST be yielded as an `Err` item once; the stream MUST then end and MUST NOT
  restart from the first page. — Verify: `error_item_then_end`.
- **R9.** An expired-token 401 mid-listing MUST refresh once through the shared gate and continue from the
  same cursor. — Verify: `refresh_mid_listing_resumes_cursor`.
- **R10.** The stream and its builder MUST be `Send`, and entry types MUST be `#[non_exhaustive]`. —
  Verify: compile-time `assert_send` test inside `tokio::spawn`.

## Design

`Files::list_names` and `Files::list_versions` take a `BucketId` and a `ListOptions` builder (prefix,
delimiter, page size) and return `impl Stream<Item = Result<FileEntry>>`. Both are thin wrappers over one
private `paginate` helper parameterized by endpoint and cursor shape, written as an
`async_stream`-style unfold: state holds the cursor and a buffered page; the helper fetches only when the
buffer is empty and the cursor is not exhausted. `FileEntry` is an enum with `File`, `HideMarker`,
`Folder` and `Unknown` variants over `core-types` wire structs. Requests go through the authorized
session and the shared refresh gate in `foundation/transport-auth`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Constant memory, lazy pages | R4 |
| Terminate only on null cursor | R3 |
| Default page size 1,000 | R5 |
| Folder entries distinct from files | R6 |
| Offline unit-testable | all requirements via the `HttpTransport` mock |

## Open questions from the intent

- Entry shape: resolved — one `FileEntry` enum with file, hide-marker, folder and unknown variants. (R6, R7)
- Drop behavior: resolved — dropping stops requests; no server state. (R4)

## Areas of concern

1. A short-page termination bug silently truncates listings and is invisible in small tests; R3 uses a
   deliberately uneven page sequence. Owner: Applied AI. Covered by R3 and a surviving-mutant gate.
2. The two endpoints have different cursor shapes; mixing them up repeats or skips entries. Owner:
   Applied AI. Covered by R2.
