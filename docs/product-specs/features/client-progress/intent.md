---
type: Intent
title: "Report upload and download progress"
description: "A callback that reports bytes transferred during uploads and downloads."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Report upload and download progress
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Large transfers run for minutes. Applications (CLIs, UIs, job runners) need to show progress and detect stalls,
but the SDK hides the upload loop and download stream. The Go SDK exposes `WithProgress` for writers and a
`Reader.Progress` field for downloads; callers of the Rust SDK have no hook.

## Proposed outcome
An optional progress callback, set per transfer, receives `(done, total)` byte counts as bytes move. For
uploads it counts bytes accepted by the server, including parts already completed by a resumed upload. For
downloads it counts bytes delivered to the caller. The final callback marks the end of reporting, not success.

## Affected users and APIs
- Applications that display or log transfer progress.
- Upload builders (single, multipart, resume) and the download readers (by name, by ID, ranged).
- No B2 endpoint changes; it observes transfers in `files-upload`, `large-*` and `files-download-*`.

## Constraints
- Total is `-1` when unknown (unbounded stream upload, or a download without `Content-Length`).
- Callbacks for one transfer are serialized and never overlap; counts are monotonic.
- A terminal callback is always emitted; receiving it does not prove success, so callers still check the result.
- A slow or panicking callback must not corrupt the transfer; the callback must not block the I/O path indefinitely.
- Optional and zero-cost when unset.

## Open questions
- Callback type: closure (`Fn(u64, i64)`) versus a trait or channel. Recommended: a `Send + Sync` closure behind
  `Arc`, resolved in the spec.
- Whether the resumed-upload initial credit is one callback or folded into the first. Recommended: one callback.
