---
type: Plan
title: "Bucket event notification rules"
description: "Build steps and green condition for bucket-notification-rules."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-notification-rules/spec.md
---
# Plan: Bucket event notification rules (from intent.md and spec.md)

Wave: 3. Depends on: foundation (Wave 0) — core-types, transport-auth, errors-retries.
Also depends on: bucket-crud (Wave 1) for bucket IDs and the executor path.

## Files that change
- `src/buckets/notifications.rs` (behind `unstable-data-plane`): `NotificationRule`, target configuration, `notification_rules`, `set_notification_rules`, `update_rules`, per-bucket in-process lock map, redacting wrapper for the signing secret and custom header values
- `src/types/`: wire types, catch-all enums for target type and event type
- `src/client.rs`: expose via the buckets client (`client.buckets()`)
- Tests: `tests/notifications_rules.rs`
- Fixtures: `tests/fixtures/v4/` entries `notification_rules_enabled_and_suspended.json`, `notification_rules_set_response.json`, `notification_rules_unknown_target.json`
- Demo stub: `../rust-sdk-demo/src/capabilities/bucket_notification_rules.rs`
- Changie fragment: `.changes/unreleased/`

## Order of work
1. Wire types: `NotificationRule` always serializes `name`, `eventTypes`, `isEnabled`, `objectNamePrefix`, `targetConfiguration`; inside it `targetType`, `url`, `customHeaders` `[{name,value}]`, `hmacSha256SigningSecret`, `maxEventsPerBatch` (last three omitted when unset); never serialize `isSuspended` or `suspensionReason` (R4). Serde test first.
2. Redacting wrapper for the secret and header values, excluded from `Debug`, `Display` and error text; canary test over the rule and every error variant (R6).
3. `notification_rules(bucket_id)`: HTTP GET `b2_get_bucket_notification_rules` with `bucketId` query; parse `isSuspended`, `suspensionReason` (R1). Unknown target and event types go to catch-all variants (R9).
4. `set_notification_rules(bucket_id, rules)`: POST `b2_set_bucket_notification_rules`, return stored rules; empty `Vec` sends `[]`, never `null`; docs state it is destructive (R2, R3).
5. Local validation: empty or duplicate names give `InvalidConfig` with zero calls (R5).
6. `update_rules(bucket_id, f)`: serialize per bucket ID within one process (second read sees first write); distinct buckets do not block each other (R7, R8).
7. Fill the demo stub (simulator lacks these endpoints, so the stub must use the mock transport or scripted responses; confirm how `client-simulator` handles this and note it), add the changie fragment, run `make verify`.

- **Simulator endpoint work:** Implement GET `b2_get_bucket_notification_rules` and POST `b2_set_bucket_notification_rules`, keyed by bucket. Return the stored rule list in the documented response shape; set replaces the whole set, and an empty array clears it. Validate bucket, rule structure and duplicates before mutation; preserve supported target fields and readable suspension state without logging secrets.
- Add failing tests for empty/read/set/replace/clear, bucket isolation, malformed and duplicate rules, no partial mutation, and concurrent updates; enable simulator demo checks with synthetic HTTPS target data. Sources: [get rules](https://www.backblaze.com/apidocs/b2-get-bucket-notification-rules), [set rules](https://www.backblaze.com/apidocs/b2-set-bucket-notification-rules), and R1–R9.

## Risks
- Spec concern 1: replace-all with a stale read deletes other rules; the in-process lock only partly mitigates, documented.
- Spec concern 2: holding an async mutex across network awaits can stall callers; the caller's deadline bounds it. Hold no lock beyond the per-bucket one.
- Spec concern 3: secret exposure; redaction must hold for every formatter (R6 canary).
- The simulator does not implement these endpoints, so the PASS flip in the demo depends on a mock-backed path; if that is unavailable after 3 attempts, follow the skip rule.

## Done — green condition (ALL hold before the next feature)
- `make verify` is green; paste output.
- These tests pass and each FAILS when reverted: `notifications_r1_get_query_and_parse_suspended`, `notifications_r2_set_body_and_returned_rules`, `notifications_r3_empty_clears_with_empty_array`, `notifications_r4_serialization_shape`, `notifications_r5_invalid_names_rejected_no_calls`, `notifications_r6_secret_never_formatted_canary`, `notifications_r7_concurrent_update_rules_serialized`, `notifications_r8_different_buckets_do_not_block`, `notifications_r9_unknown_target_and_event_type`.
- A `.changes/unreleased` changie fragment is added.
- The demo stub ../rust-sdk-demo/src/capabilities/bucket_notification_rules.rs is filled and `cargo run` (simulator) reports `bucket-notification-rules` as PASS (not PENDING).

## If the green condition fails

If not green after 3 attempts: file an issue "bucket-notification-rules: <blocker>", mark the demo stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/bucket_notification_rules.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("bucket-notification-rules")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `bucket-notification-rules` with
**every** subcheck `PASS` (not a single stub flip). The existing `MockTransport` unit tests remain required alongside this simulator-backed demo.


## Public API, GET execution, and locking

Expose a synchronous closure `FnOnce(&mut Vec<NotificationRule>) -> Result<(), E>`; an error
aborts without a set call. Return `Result<Vec<NotificationRule>, NotificationUpdateError<E>>` so
caller-defined errors remain usable, and return the stored rules on success. Document replace-all,
process-local serialization, and cross-process stale-read data-loss risk in rustdoc. R8 holds a
network operation open rather than blocking the synchronous closure.

Use a process-wide per-bucket registry, shared by independently constructed clients. Both
lookup/insertion and eviction hold the same map mutex. A lease holds a strong reference while
waiting or executing; remove a map-owned entry only when the registry and the departing lease
are the only strong owners, so no waiting task can acquire a different lock. Exercise three
concurrent tasks, cancellation, and distinct-bucket progress.

Add an authorized GET-with-query path to `src/client.rs` that shares the API retry executor and
401 refresh gate. Tests must cover GET wire method and query, 401 refresh and 503 retry. Use
`Secret<String>` for webhook secrets and custom header values, explicitly exposing them only in
wire serialization. Assert a fixed 32-character secret and header values in outgoing JSON, plus
redaction of canaries in diagnostics and errors. Fixture names above are planned new files.
