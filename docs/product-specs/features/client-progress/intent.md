---
type: Intent
title: "Report upload and download progress"
description: "A callback that reports bytes transferred during uploads and downloads."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Report upload and download progress

> The 0.2.0 API supersedes the original callback spelling and sentinel below: use
> `with_progress(Fn(u64, Option<u64>))`, with `None` for unknown and `Some(0)` for known empty.
> See [public API conventions](../../../public-api-conventions.md).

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
Parity target: blazer `b2/progress.go` (`progressReporter`), `b2/writer.go` (`WithProgress`, `meteredReader`) and
`b2/reader.go` (`Reader.Progress`). Additions with no blazer counterpart are marked "recommendation".
- Total is `-1` when unknown (an upload whose source length cannot be probed, or a download whose length cannot be
  determined). A zero-length transfer or range reports total `0`.
- Callbacks for one transfer run on one owner task, are serialized and never overlap, never run under a transfer
  lock, and counts are cumulative and monotonic non-decreasing. Updates may be coalesced, so an intermediate value
  is not guaranteed.
- A terminal callback is always emitted (even for a zero-byte transfer, and even when its value repeats the last
  one); receiving it, or reaching the total, does not prove success, so callers still check the result.
- A slow callback must not stall or corrupt the transfer (it only delays later updates); a panicking callback must
  not abort the transfer (recommendation: blazer does not catch panics).
- Optional and zero-cost when unset.

## Open questions
All resolved (decision, then source):
- Callback type: an `Arc`'d `Fn(u64, i64) + Send + Sync + 'static` closure. Source: blazer takes a plain
  `func(bytesComplete, bytesTotal int64)` (`b2/writer.go` `WithProgress`, `b2/reader.go` `Progress`); a closure is
  the direct Rust equivalent (recommendation for the exact bounds).
- Resumed-upload credit: each already-completed part is credited to `done` as the upload reaches it, through the
  normal coalesced callbacks, not as one dedicated callback. Source: blazer `b2/writer.go` `uploadChunk`
  (`w.reporter.add(completedBytes(cnk.buf))`) and its doc ("resuming also credits bytes in completed parts").
  The earlier "one callback" recommendation is dropped because blazer coalesces and makes no per-call promise.
- Download total: the whole-object download reports the response `Content-Length` when present, else `-1`
  (recommendation: blazer's whole-object reader always reports `-1`; only a finite range resolves a total, via a
  HEAD request). A finite range reports the bytes actually available, clipped at end of file.
