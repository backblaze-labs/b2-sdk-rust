---
type: Spec
title: "Application keys: create, list, delete"
description: "Numbered requirements and design for key create/list/delete, one-time secret handling and lifetime validation."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/keys-crud/intent.md
---

# Spec: Application keys: create, list, delete
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `keys.crud`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: create/list/delete, plus local zero-page-size rejection. The
unknown-key classification fix landed after the live run (#110).
[Demo evidence](../../live-verification.md#bucket-settings-and-keys).

## What it does
Creates an application key (`b2_create_key`: `/b2api/v3/` for no scope or one bucket, `/b2api/v4/` for a
multi-bucket scope, per blazer `base.CreateKey` / `CreateKeyMultiBucket`), lists key metadata with cursor
pagination (`b2_list_keys` on `/b2api/v4/`) and deletes a key by ID (`b2_delete_key`, `/b2api/v4/`). The secret is present only on the value returned by `create`.
The lifetime is validated locally: zero or absent means no expiry, otherwise at least one second and less
than 1000 days, with sub-second fractions of a valid duration truncated to whole seconds.

## What it does not do
No multi-bucket scoping (that is `keys-multi-bucket`); no secret recovery or rotation helper; no automatic
deletion of keys the SDK created; no capability preflight (B2 remains authoritative for access decisions);
no bucket-scoped convenience wrapper beyond what `keys-multi-bucket` defines; no retry policy (that is
`foundation/errors-retries`).

## Limits & caveats
The secret is returned once and listing never returns it. A key listing has no total count; a page may
carry a `nextApplicationKeyId` cursor and the final batch can arrive with a null cursor, so the last page's
keys must be processed. A key with no expiry has `expirationTimestamp: null` (or absent or `0`, which blazer
`keyExpiration` also maps to no expiry), mapped to `None`, never an epoch time. A positive sub-second and a
1000-day-or-longer lifetime are rejected with `Error::InvalidConfig`-class validation before any request
(blazer `base.ErrInvalidDuration`); a negative lifetime is unrepresentable because `std::time::Duration` is
unsigned. A `namePrefix` without a bucket scope is rejected locally (blazer `Client.CreateKey`). `Debug` and `Display` of a created key redact
the secret. Mirrors Go `Client.CreateKey` / `ListKeys` / `Key.Delete` (`b2/key.go`, `base/base.go`).

## Requirements

- **R1.** `keys().create(name, options)` MUST send `POST b2_create_key` with `accountId`, `keyName`,
  `capabilities` and the optional `validDurationInSeconds` and `namePrefix`, to `/b2api/v3/` when the scope
  is absent or one bucket and to `/b2api/v4/` for a multi-bucket scope, and return the created key including
  `applicationKeyId` and `applicationKey`. Source: blazer `base.CreateKey`, `base.CreateKeyMultiBucket`,
  `b2types.CreateKeyRequestV3/V4`. — Verify: `create_sends_expected_body`
  against a verbatim v4 fixture asserts the JSON body and the parsed key.
- **R2.** The secret MUST be present only on the `create` result; `list` results MUST NOT expose a secret
  field. — Verify: `list_has_no_secret_field` (type-level: the listed type has no secret accessor) and a
  fixture parse test.
- **R3.** The secret MUST use the redacting wrapper: never in `Debug`, `Display`, error strings or tracing.
  — Verify: `created_key_secret_canary` seeds a marker and asserts zero occurrences in `{:?}`/`{}` output
  and every error variant.
- **R4.** A lifetime of `None`/zero MUST omit `validDurationInSeconds`; a lifetime of at least 1s and under
  1000 days MUST be sent as whole seconds (fractions of 1s or more truncated). `Some(Duration::ZERO)` is the
  same as `None`. — Verify: `lifetime_valid_bounds` table test (0, 1s, 1.9s sent as 1, 999 days,
  1000 days minus 1ns sent as 86399999).
- **R5.** A sub-second positive or a 1000-day-or-longer lifetime (including `Duration::MAX`, with no
  integer overflow) MUST fail locally with a validation error and MUST NOT send a request. — Verify:
  `lifetime_invalid_sends_nothing` (mock transport records zero requests for 0.5s, exactly 1000 days, and
  `Duration::MAX`).
- **R6.** `keys().list(page_size)` MUST return a lazy `Stream` that sends `b2_list_keys` with
  `maxKeyCount` and `startApplicationKeyId`, follows `nextApplicationKeyId`, and stops only when it is
  null or empty (blazer `Client.ListKeys` treats `""` as the end). `page_size` is `Option<u32>`: `None`
  sends 1,000 (the SDK default), above 10,000 is clamped to 10,000, and `Some(0)` fails locally
  (zero page size was rejected locally in live mode). — Verify: `list_follows_cursor_until_null` with three pages including a short middle page.
- **R7.** The final batch MUST be yielded even when its cursor is null (blazer `Client.ListKeys` returns the
  last keys together with `io.EOF`; no dropped last page). — Verify:
  `list_yields_final_batch`.
- **R8.** `keys().delete(key_id)` MUST send `b2_delete_key` with `applicationKeyId` and return the deleted
  key metadata; deleting an unknown key MUST surface a classified not-found error. The [live repro](../../live-verification.md#bucket-settings-and-keys) observed HTTP 400
  `bad_request` with “application key does not exist.” The classification fix in #110 is covered offline. — Verify:
  `delete_by_id_and_not_found` using the mock transport.
- **R9.** A null, absent or zero `expirationTimestamp` MUST map to `None`; a millisecond value MUST map to a UTC instant.
  — Verify: `expiry_maps_null_and_millis` fixture test.
- **R10.** Every public async method's future MUST be `Send`, and the types MUST be `#[non_exhaustive]`.
  — Verify: compile-time `assert_send` test inside `tokio::spawn`.

- **R11.** A `namePrefix` with no bucket scope MUST fail locally with a validation error and send no
  request. — Verify: `prefix_without_bucket_rejected_sends_nothing` (source: blazer `Client.CreateKey`
  "Prefix requires at least one bucket").

## Design

`client.keys()` is a cheap view over `ClientInner` returning a `Keys` handle. `Keys::create` takes a
`CreateKeyOptions` builder (capabilities, optional bucket scope, optional prefix, optional `Duration`);
local validation happens in the builder's `build` step so an invalid lifetime never reaches the transport.
`Keys::list` returns `impl Stream<Item = Result<Key>>` driven by an internal page loop over
`b2_list_keys`; the cursor is the only termination signal. `Keys::delete` takes a `KeyId` newtype from
`core-types`. The endpoint version for create is chosen by the validated scope (see R1 and
`keys-multi-bucket`). Responses deserialize into `#[non_exhaustive]` wire structs; the created-key type carries a
redacting secret wrapper, the listed-key type has no secret. Calls go through the authorized session and
the shared refresh gate in `foundation/transport-auth`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Secret only on creation, never logged | R2, R3 |
| Lifetime 0 or ≥1s and <1000 days, local failure | R4, R5 |
| Pagination does not lose the final batch | R6, R7 |
| Offline unit-testable | all requirements via the `HttpTransport` mock |

## Open questions from the intent

- Lifetime type: resolved — `Option<Duration>`; `None` and `Some(Duration::ZERO)` mean no expiry; source
  blazer `b2.Lifetime`. (R4)
- Listing shape: resolved — lazy `Stream`, consistent with `files-list`; page size per R6. (R6)
- Prefix without a bucket: resolved — rejected locally; source blazer `Client.CreateKey`. (R11)

## Areas of concern

1. Off-by-one at the lifetime bounds (exactly 1s, exactly 1000 days) is easy to get wrong. Owner: Applied
   AI. Covered by R4 and R5 boundary cases.
2. Secret leakage through `Debug`/error formatting is a security boundary. Owner: Applied AI / security
   reviewer. Covered by R3.
