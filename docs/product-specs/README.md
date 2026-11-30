---
type: reference
title: "Change intents and feature specs"
description: "Each feature gets docs/product-specs/<slug>/ holding its intent and spec; the plan lives under docs/exec-plans/."
status: active
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Change intents and feature specs

Each non-trivial change gets a folder `docs/product-specs/<slug>/` holding its `intent.md` and `spec.md`.
The `plan.md` lives in `docs/exec-plans/active/<slug>/plan.md` while in progress and moves to
`docs/exec-plans/completed/<slug>/plan.md` after merge. The files are written in order; a human approves
each one before the next is written (the approval is a commit or a PR review, not an agent's edit to the
status line).

| File | Written by | Approved by | Holds |
| --- | --- | --- | --- |
| `intent.md` | Originator (with Claude) | Product owner | Problem, outcome, constraints, open questions. No design. |
| `spec.md` | Claude, from the intent | Product owner; area owner for flagged concerns | Numbered requirements R1.., design, constraint table, concerns. |
| `docs/exec-plans/active/<slug>/plan.md` | Claude in plan mode | Engineer doing the work | Files, ordered steps citing R numbers, risks, proof. |

Small fixes with a clear reproduction in a GitHub issue can skip these and start from a failing test.
The `ai-native-sdlc` skill in `.claude/skills/` routes to the next step from what exists.

## This SDK's feature set

The SDK mirrors the Go SDK ([`blazer`](https://github.com/Backblaze/blazer)) surface. Features are
sourced from the internal Core SDKs page §6–9 and the Blazer usage guide, implemented in async Rust.

**Foundation (built first; every feature depends on it):**

| Slug | Covers |
| --- | --- |
| [`client-auth`](client-auth/) | Client construction, authorize, session reuse/refresh, persistence, custom transport, User-Agent, host validation. |
| [`errors-retries`](errors-retries/) | The public `Error`, classification, and the retry/backoff executor with upload-URL renewal. |
| [`core-types`](core-types/) | ID newtypes, wire types, extensible enums, percent-encoding, v4 fixtures. |

**Features:**

| Slug | Covers | B2 calls |
| --- | --- | --- |
| [`buckets`](buckets/) | Create / list / update / delete buckets. | `b2_create_bucket`, `b2_list_buckets`, `b2_update_bucket`, `b2_delete_bucket` |
| [`bucket-settings`](bucket-settings/) | Lifecycle, CORS, default encryption, default Object Lock, replication config. | (bucket calls) |
| [`keys`](keys/) | Application keys, single- and multi-bucket. | `b2_create_key`, `b2_list_keys`, `b2_delete_key` |
| [`listing`](listing/) | Lazy paginators for names, versions, parts, unfinished, keys. | `b2_list_file_names`, `b2_list_file_versions`, `b2_list_parts`, `b2_list_unfinished_large_files` |
| [`objects-metadata`](objects-metadata/) | File info, hide/reveal, delete version. | `b2_get_file_info`, `b2_hide_file`, `b2_delete_file_version` |
| [`upload`](upload/) | Single upload and large/multipart upload with resume. | `b2_get_upload_url`, `b2_upload_file`, `b2_start_large_file`, `b2_get_upload_part_url`, `b2_upload_part`, `b2_finish_large_file`, `b2_cancel_large_file` |
| [`download`](download/) | By name/id, byte ranges, SHA-1 verify, parallel ranged. | `b2_download_file_by_name`, `b2_download_file_by_id` |
| [`copy`](copy/) | Server-side copy, large-file copy in parts. | `b2_copy_file`, `b2_copy_part` |
| [`object-lock`](object-lock/) | Per-file retention and legal hold. | `b2_update_file_retention`, `b2_update_file_legal_hold` |
| [`encryption`](encryption/) | SSE-B2 and SSE-C on upload/download/copy. | (header-level) |
| [`notifications`](notifications/) | Bucket notification rules and webhook signature verify. | `b2_get_bucket_notification_rules`, `b2_set_bucket_notification_rules` |
| [`download-auth`](download-auth/) | Temporary prefix tokens and authorized object URLs. | `b2_get_download_authorization` |
| [`progress`](progress/) | Upload/download progress reporting. | (transfer-level) |

**Deferred past v0** (specs may exist, not built in the first implementation wave): `sync`, `compose`,
and the experimental `x/` equivalents.

## Go-parity capability coverage (34 native capabilities)

The design target is parity with the Go SDK. The 34 user-facing B2 **native** capabilities are taken from
the harness capability registry (`sdks/_parity/capability-registry.tsv`), excluding the non-native-storage
entries `api.backup`, `api.partner`, `surface.s3` and `urls.s3_presign`. Every one maps to a feature below,
so a spec that drops one is a visible gap.

| Capability | Folder |
| --- | --- |
| `client.auth_persistence` | client-auth |
| `bucket.crud` | buckets |
| `bucket.cors`, `bucket.lifecycle`, `bucket.replication_config`, `bucket.replication_helper`, `lock.bucket_default` | bucket-settings |
| `keys.crud`, `keys.multi_bucket` | keys |
| `files.list` | listing |
| `files.metadata`, `files.hide`, `files.delete_version` | objects-metadata |
| `files.upload`, `large.multipart`, `large.concurrent_parts`, `large.resume`, `large.unbound_incremental` | upload |
| `files.download_content`, `files.download_by_id`, `large.parallel_download`, `urls.native_download` | download |
| `files.server_side_copy`, `large.compose_mixed` | copy |
| `lock.per_file_retention`, `lock.legal_hold`, `lock.bypass_governance` | object-lock |
| `enc.sse_b2`, `enc.sse_c` | encryption |
| `bucket.notification_rules`, `bucket.inbound_webhook` | notifications |
| `client.progress` | progress |
| `client.sync` | sync (deferred past v0) |
| `client.simulator` | test infra (see issue #18) |

Each feature's `spec.md` lists the registry capabilities it covers in its header, so coverage is traceable
cell by cell against the parity matrix.

## Templates

Templates match [`blazer`'s](https://github.com/Backblaze/blazer/blob/main/docs/product-specs/README.md).
See [`client-auth`](client-auth/) for a worked example of all three files.

### intent.md

```markdown
# Intent: <short title>
Author: <name>. Issue: #<n>. Status: draft.

## Problem
## Proposed outcome
## Affected users and APIs
## Constraints
## Open questions
```

### spec.md

```markdown
# Spec: <title>
From: intent.md (<author>). Status: ready for review.

## Requirements
- R1. <testable statement: request shape, returned value, error> — Verify: <method>

## Design
## How each constraint is met
| Constraint | Met by |
## Areas of concern
```

### plan.md

```markdown
# Plan: <title> (from intent.md and spec.md)

## Files that change
## Order of work
1. <step> (R1).
## Risks
## Proof
- R1: <test name; fails when the change is reverted>
```
