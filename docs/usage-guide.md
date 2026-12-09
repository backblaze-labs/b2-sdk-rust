# How to Use the Backblaze B2 Rust SDK

The Rust SDK uses the B2 Native API. Its client authorizes an application key and shares the resulting session. The crate is **unpublished and pre-release**. File operations and other data-plane APIs require the off-by-default `unstable-data-plane` feature and may change before release. See the [README](../README.md).

## Prerequisites

Use Rust 1.88 or newer, a Tokio runtime, an existing B2 bucket and an application key with the permissions needed for your operations. Prefer a scoped key. The first transfer needs bucket lookup, file write and read, and version deletion permissions.

Set `B2_APPLICATION_KEY_ID`, `B2_APPLICATION_KEY`, and `B2_BUCKET_NAME` in the environment. The example reads these variables explicitly. Do not hard-code or print the application key.

## Install

Until the crate is published, add a path dependency to your application's Cargo.toml: `b2-sdk = { path = "../b2-sdk-rust", features = ["unstable-data-plane"] }`. Adjust the path to the checkout. Add Tokio with runtime, macros and I/O support, and add `bytes` when using `Bytes` directly.

The default `reqwest-backend` feature supplies HTTP transport. See [Cargo.toml](../Cargo.toml) for feature definitions.

## Make your first transfer

The complete [first-transfer example](../examples/usage_first_transfer.rs) looks up the bucket, uploads unique content, downloads the returned version by ID and deletes that version. Run it from the SDK checkout with `cargo run --example usage_first_transfer --features unstable-data-plane`.

This performs real B2 operations. The example attempts deletion after a successful upload even if download fails. If cleanup fails, inspect the bucket for the version. Check the read result and `DownloadReader::verification()`; whole-file verification can be unavailable. A failed multipart upload can also leave an unfinished upload.

## Work with buckets

`client.buckets()` returns a `BucketsClient`. Use `get`, `list`, `create`, `update`, and `delete` with the types in [buckets](../src/buckets/mod.rs). Creation first looks for the name and returns an existing bucket without applying creation attributes. Inspect `CreatedBucket.existed`. With `BucketUpdate`, supply only settings you intend to change.

## Upload files

`client.files().upload` accepts an `UploadBody`, bucket ID, name and `UploadOptions`. Use `Bytes` for small in-memory content or `UploadFile::open` for a replayable local file. Inspect `UploadResult::whole_file_verification()` to distinguish verified from unavailable whole-file verification. [Upload API](../src/files/upload.rs)

Set `part_size` and `concurrency` for multipart transfers. The SDK buffers parts, so account for concurrency multiplied by part size. Non-final parts must satisfy the B2 minimum.

### Resume multipart uploads

Use `UploadOptions::resume(true)` with a replayable source and the original part layout and metadata. Resume verifies compatibility before reusing parts. SSE-C resume also needs a stable matching customer key ID. Keep the original source unchanged. An error can expose an unfinished ID through `Error::orphaned_file_id()`. [Resume implementation](../src/files/large_upload.rs)

### Stream and cancel uploads

`UploadStream::new` wraps a single-pass stream. A source that cannot be reopened may be unable to retry a failed read. If a whole-file SHA-1 is unavailable, the result reports whole-file verification as unavailable. Parts carry their own checksums.

Multipart cleanup depends on the upload options and source. A known-length replayable upload with resume enabled remains unfinished after failure or cancellation so it can be resumed. For fresh non-replayable or unknown-length sources, cancellation on failure is best effort; on future drop it also depends on the runtime remaining available. There is no public general-purpose upload cancellation handle or high-level cancel/list-unfinished method. Inspect an unfinished ID reported on an error and use the appropriate Native API operation for manual recovery. Compose and sync have their own cancellation handles. [Upload API](../src/files/upload.rs)

## Download files and report progress

`download_content` reads by bucket and name, and `download_by_id` selects an exact version. Both return an asynchronous `DownloadReader`. Read to completion and check `verification()`. A range or an unavailable checksum can leave verification unavailable. Use `head_by_id` or `head_by_name` for download metadata, including the customer key when required. [Download API](../src/files/download.rs)

Upload, download and parallel-download options accept progress callbacks. A total of `-1` means unknown. Progress is not proof of success: check the transfer result and verification state. See `FilesClient::parallel_download` and its types in [parallel.rs](../src/files/parallel.rs).

## Manage files

`list_names` and `list_versions` return streams; consume them and handle errors. `ListOptions` configures prefix, delimiter and page size. Folder entries are listing prefixes, not file versions. Use `info_by_id` or `info_by_name` for metadata, `hide` to create a hide marker, `reveal` to remove a current marker, and `delete_version` to delete a specific ID and name. [Files API](../src/files/mod.rs)

## Server-side copy

`FilesClient::copy` copies a source file ID to a destination bucket and name. `CopyOptions` supports a range, metadata and source/destination SSE-C settings. Copy permissions and service limits apply. [Copy API](../src/files/copy.rs)

## Compose a large file

`FilesClient::compose` combines `ComposePart::upload` and `ComposePart::copy` parts. Configure content type, checksum, retention, legal hold or `ComposeCancellation` with `ComposeOptions`. Part ordering and B2 multipart size rules matter. [Compose API](../src/files/compose.rs)

## Sync a local directory

`sync` uploads a local directory under a destination prefix. `SyncOptions` selects a comparator, concurrency, cancellation and dry-run mode. Inspect `SyncResult` for uploaded, unverified, skipped and failed paths. On failure, `SyncError::result()` retains partial results. The implementation supports Linux, macOS and Windows; other platforms return an unsupported-platform error. [Sync API and example](../src/sync/mod.rs)

## Application keys and capabilities

`client.keys().create`, `list` and `delete` manage keys. Build `CreateKeyOptions` with capabilities and optional bucket, prefix and lifetime restrictions. Listed `Key` values expose capabilities; a created key's secret is sensitive and is not returned by later listing. The client does not expose a general public accessor for the current session's full capability list. `allowed_bucket_ref` provides a narrower trusted bucket identity when available. [Keys](../src/keys.rs) · [Client](../src/client.rs)

## Replication

Preview bucket APIs include typed replication configuration, rules, source and destination types. `setup_replication` and `replication_status` provide a higher-level setup and inspection path. Suitable source and destination permissions are required. Successful configuration does not by itself prove object delivery. [Replication types](../src/buckets/replication.rs) · [Helpers](../src/buckets/replication_helper.rs)

## Server-side encryption

`UploadOptions::sse_b2()` selects SSE-B2. Omitting an upload encryption setting inherits the bucket default. Configure a bucket default with `DefaultServerSideEncryption::sse_b2()`.

For SSE-C, create a `SseCustomerKey` from 32 bytes and provide it to each upload, download or keyed HEAD operation that needs it. Preserve the original secret. Copy can use separate source and destination keys. Key IDs are caller-supplied labels, not derived from the key. [Encryption API](../src/encryption.rs) · [Encryption contract](b2-contracts.md)

## Object Lock and legal hold

For an Object Lock-enabled bucket, `UploadOptions::retention` and `legal_hold` set file protection. `update_retention` and `update_legal_hold` modify an existing version when the caller has permission. Governance bypass requires the explicit `BypassGovernance` marker; compliance retention and legal holds have their own service rules. Review server policy before creating protected versions. [Retention](../src/files/retention.rs) · [Legal hold](../src/files/legal_hold.rs)

## Event notifications

Bucket notification-rule methods read and replace rules. `update_rules` offers a read/modify/write helper; review concurrency behavior before using multiple writers. The preview `notifications::verify_and_parse` verifies a webhook signature over the exact raw request body before parsing. Limit the input body and keep the signing secret private. Parsing alone does not authenticate an event. [Bucket rules](../src/buckets/notifications.rs) · [Webhook verification](../src/notifications.rs)

## Download authorization

`client.urls().auth_token` obtains a prefix-scoped download token, and `auth_url` builds an authorized URL. `DownloadToken` and `AuthorizedUrl` wrap secrets; expose them only at the request boundary and do not log them. These are Native API URLs, not S3 presigned URLs. [URL API](../src/urls.rs)

## Persist authorization across restarts

Pass an `Arc<FileSessionStore>` to `ClientOptions::session_store` to persist authorization data. The client validates cached sessions and can reauthorize when appropriate. Treat the store as sensitive credential material and protect its path. Check `Client::take_persistence_warnings` for persistence failures after initialization. [Session stores](../src/auth/store.rs)

## Imports and features

Import `Client` and `ClientOptions` from `b2_sdk`; feature-specific types live in modules such as `b2_sdk::files`, `b2_sdk::keys` and `b2_sdk::notifications`. The default feature supplies the HTTP backend. Disable default features only when providing a suitable `HttpTransport`; enable `simulator` separately for the in-crate test backend.

## S3-compatible tooling

This SDK speaks the B2 Native API. Applications that need AWS SDK interfaces or S3 Signature Version 4 should use an S3-compatible client configured for B2's S3 endpoint. This crate does not expose an S3 client or S3 presigned-URL API.

## Reliability and security

The client applies retry and authorization-refresh behavior. Upload and multipart-finish retries have operation-specific rules; check the final result. `ClientOptions::transport` injects an `HttpTransport`, and `user_agent_suffix` appends an application identifier. `danger_accept_any_host` is intended for the simulator and must not be used for production endpoints. The crate does not expose a Blazer-style verbose logging switch. Avoid logging tokens, authorized URLs, keys or untrusted response bodies. [Transport](../src/transport/mod.rs) · [Retry](../src/retry/mod.rs)

## Handle errors

`Error::kind`, `status`, `b2_code`, `is_not_found`, `is_conflict`, `is_retryable` and `is_lock_refusal` provide structured information. A retryable classification is not permission to blindly repeat every operation: consider idempotency and unknown outcomes. Check `orphaned_file_id` when multipart cleanup reports an unfinished upload. [Error API](../src/error.rs)

## Test without a network

Enable `simulator` and inject `transport::Simulator` using `ClientOptions::transport`. The simulator can seed buckets, record calls and script failures. It models a subset of B2 and does not prove live permissions or service behavior. The SDK's [tests](../tests) illustrate the supported seam. Use `danger_accept_any_host` only for this controlled test setup.

## Runtime support and upgrades

The minimum Rust version is 1.88 and the crate uses edition 2024. Async SDK operations require Tokio. The sync API has the platform restriction described above. The crate is pre-release and the preview feature is unstable; pin a revision or release when available, and read the [changelog](../CHANGELOG.md) and release notes before upgrading.

## Capabilities reference

| Area | Entry points | Availability and limits |
| --- | --- | --- |
| Client and sessions | `Client::new`, `ClientOptions`, `FileSessionStore` | Default foundation; constructor authorizes or restores a session. |
| Buckets | `client.buckets()`, `BucketCreate`, `BucketUpdate`, `BucketFilter` | CRUD in default surface; some advanced settings are preview. |
| Files and metadata | `client.files()`, `list_names`, `list_versions`, `info_by_id`, `info_by_name` | Preview; streams surface errors during iteration. |
| Upload and resume | `upload`, `UploadFile`, `UploadStream`, `UploadOptions` | Preview; replayability and whole-file verification depend on source. |
| Download and progress | `download_by_id`, `download_content`, `parallel_download` | Preview; consume readers and inspect verification. |
| Copy and compose | `copy`, `compose`, `CopyOptions`, `ComposePart` | Preview; service permissions and part constraints apply. |
| Sync | `sync`, `SyncOptions`, `SyncResult` | Preview; local-directory synchronization on supported platforms. |
| Keys and URLs | `client.keys()`, `client.urls()` | Preview; created secrets and authorized URLs are sensitive. |
| Encryption and locks | `SseCustomerKey`, `UploadOptions`, `update_retention`, `update_legal_hold` | Preview; keys and Object Lock permissions remain caller responsibilities. |
| Replication and notifications | `buckets::replication`, `buckets::notifications`, `notifications::verify_and_parse` | Preview; configuration does not prove delivery. |
| Errors and transport | `Error`, `ErrorKind`, `HttpTransport`, `RetryPolicy` | Foundation APIs; transport implementers own backend behavior. |
| Simulator | `transport::Simulator` | Requires `simulator`; offline model with limited fidelity. |
