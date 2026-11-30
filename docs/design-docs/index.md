---
type: index
title: "Design documents"
description: "Index of recorded design decisions and threat models."
status: active
owner: team:applied-ai
stale_after: 2027-05-30T00:00:00Z
---
# Design documents

## Accepted decisions

- [Override the host allowlist through a `danger_`-prefixed builder method, not a cargo feature](../product-specs/foundation/transport-auth/spec.md#open-questions-from-the-intent). The override exists for the local simulator only.
- [Redact secrets with a wrapper type and sensitive headers](../product-specs/foundation/transport-auth/spec.md). Credentials never reach `Debug`, `Display`, errors or tracing.

## Accepted nos

- [Do not derive an SSE-C key ID from the key](../product-specs/features/enc-sse-c/spec.md). The caller chooses the label separately from the key and its fingerprint (R8).
- [Do not accept an SSE-C key as a client or writer default](../product-specs/features/enc-sse-c/spec.md). A key is per request and the SDK never retains it (R11).
- [Do not persist the application key](../product-specs/foundation/transport-auth/spec.md). The session store holds the token and endpoints only (R8).

## Threat models

- [Credentials and secrets](threat-model-credentials.md)
