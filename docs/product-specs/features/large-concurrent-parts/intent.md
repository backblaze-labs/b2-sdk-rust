---
type: Intent
title: "Bounded concurrent part upload"
description: "Upload large-file parts in parallel under a semaphore bound, with a documented memory ceiling."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Bounded concurrent part upload
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Uploading parts one at a time leaves bandwidth unused on large files. Unbounded parallelism is worse: it
exhausts memory (each in-flight part is buffered), file descriptors and the account's connection budget,
and one failed part must not leave sibling tasks running. The Go SDK exposes `Writer.ConcurrentUploads`;
the Rust SDK needs the same knob with a hard bound and safe cancellation.

## Proposed outcome
A `concurrency` option on the large-file upload, default 4 and valid from 1 to 32, enforced by a
`tokio::sync::Semaphore`. At most that many parts are read, hashed and in flight at once, so peak part
memory is `concurrency x part size`. The first unrecoverable part error cancels the remaining parts and
the upload; the finish call still receives the ordered `partSha1Array`.

## Affected users and APIs
- Users uploading large files on fast links.
- `b2_upload_part` (and `b2_get_upload_part_url`) issued concurrently; one upload URL per in-flight part.
- Builds on `large.multipart`; no new B2 endpoints.

## Constraints
- Default 4; accepted range 1..=32; values outside it are rejected, not clamped silently.
- Peak RAM for part buffers is `concurrency x part size` and is documented.
- Parts are read and buffered only after a permit is acquired (backpressure on the reader).
- Cancellation safe: dropping the future aborts in-flight parts and cancels the large file.
- Result must be identical to the sequential upload (same ordered SHA-1 array and file).

## Decisions on open questions
- Adaptive default: decided, no; a fixed default of 4 with the memory formula documented. The 4 comes from the
  Core SDKs page ("a small pool, e.g. 4"); blazer's `ConcurrentUploads` defaults to 1 when unset
  (`b2/writer.go:638-641`), so the default of 4 is a deliberate deviation. Requirement: spec R1, R3.
- `JoinSet` versus `buffer_unordered`: decided, `JoinSet` with a semaphore, for explicit abort control. Blazer
  (Go goroutines and a channel, `b2/writer.go:638-650`) is silent on the Rust primitive. Requirement: spec R6, R7.
