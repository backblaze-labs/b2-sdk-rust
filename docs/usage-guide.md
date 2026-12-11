# How to Use the Backblaze B2 Rust SDK

**DRAFT for documentation-writer review.** This guide describes crate version **0.1.0**, pinned to SDK source commit `56ecf54523c681266ee9f43aa04b3427a68a74d5` on main. The crate is pre-release; its data-plane surface is behind the off-by-default `unstable-data-plane` feature. Review this draft before publication and refresh the version and source pin when the SDK changes.

The Backblaze B2 Rust SDK uses the B2 Native API. Create an asynchronous `Client` with an application key ID, application key and `ClientOptions`; the constructor authorizes or restores a session, and the client shares that session across its service clients. Operations return `Result`, and transfers run on Tokio. The SDK is maintained in [backblaze-labs/b2-sdk-rust](https://github.com/backblaze-labs/b2-sdk-rust).

If your application needs the AWS SDK interface or S3 Signature Version 4, use an S3-compatible client configured for B2 instead. Native download authorization from this SDK is a different mechanism. Because this is a pre-1.0 crate, pin your dependency and review release notes before upgrading.

## Prerequisites

Use Rust 1.88 or newer, a Tokio runtime, an existing B2 bucket and an application key with the permissions needed for your operations. Prefer a scoped key. The first transfer needs bucket lookup, file write and read, and version deletion permissions.

Set `B2_APPLICATION_KEY_ID`, `B2_APPLICATION_KEY`, and `B2_BUCKET_NAME` in the environment. The example reads these variables explicitly. Do not hard-code or print the application key.

Use a private bucket dedicated to experiments and a scoped application key. Creating keys, modifying replication or applying Object Lock requires additional capabilities and can change account resources. The SDK does not automatically load a `.env` file or these variables; the first example reads them explicitly. Keep credentials out of source control and logs.

## Install the SDK

Until the crate is published, add a path dependency to your application's Cargo.toml: `b2-sdk = { path = "../b2-sdk-rust", features = ["unstable-data-plane"] }`. Adjust the path to the checkout. Add Tokio with runtime, macros and I/O support, and add `bytes` when using `Bytes` directly.

The default `reqwest-backend` feature supplies HTTP transport. See [Cargo.toml](../Cargo.toml) for feature definitions.

For an application using these examples, enable Tokio’s `macros`, `rt-multi-thread`, and `io-util` features. Add `futures-util` to consume listing streams and `bytes` when constructing an in-memory body. The `simulator` feature is separate and intended for offline testing. Resolve the dependency to the pinned revision when you need reproducible behavior; a path dependency follows your local checkout.

## Make your first transfer

The complete [first-transfer example](../examples/usage_first_transfer.rs) looks up the bucket, uploads unique content, downloads the returned version by ID and deletes that version. Run it from the SDK checkout with `cargo run --example usage_first_transfer --features unstable-data-plane`.

This performs real B2 operations. The example attempts deletion after a successful upload even if download fails. If cleanup fails, inspect the bucket for the version. Check the read result and `DownloadReader::verification()`; whole-file verification can be unavailable. A failed multipart upload can also leave an unfinished upload.

The complete example below is also checked in as [usage_first_transfer.rs](../examples/usage_first_transfer.rs). It creates a unique object name, compares the returned bytes, and attempts to delete the exact uploaded version. A successful compilation does not execute the example or establish that your key has the required permissions.

```rust
//! Upload, read, and delete one version in an existing bucket.
#[cfg(feature = "unstable-data-plane")]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use b2_sdk::files::download::DownloadOptions;
    use b2_sdk::{Client, ClientOptions, UploadOptions};
    use bytes::Bytes;
    use tokio::io::AsyncReadExt;

    let id = std::env::var("B2_APPLICATION_KEY_ID")?;
    let key = std::env::var("B2_APPLICATION_KEY")?;
    let bucket_name = std::env::var("B2_BUCKET_NAME")?;
    let client = Client::new(id, key, ClientOptions::new()).await?;
    let bucket = client.buckets().get(&bucket_name).await?;
    let name = format!(
        "rust-sdk-guide/{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    );
    let files = client.files();
    let uploaded = files
        .upload(
            &bucket.bucket_id,
            &name,
            Bytes::from_static(b"Hello from B2!\n"),
            UploadOptions::default(),
        )
        .await?;
    let version = uploaded.into_version();
    let transfer: Result<(), Box<dyn std::error::Error>> = async {
        let mut reader = files
            .download_by_id(&version.file_id, DownloadOptions::default())
            .await?;
        let mut contents = Vec::new();
        reader.read_to_end(&mut contents).await?;
        if contents != b"Hello from B2!\n" {
            return Err("downloaded bytes differ".into());
        }
        println!(
            "Read {} bytes; verification: {:?}",
            contents.len(),
            reader.verification()
        );
        Ok(())
    }
    .await;
    let cleanup = files
        .delete_version(&version.file_id, &name, Default::default())
        .await;
    if let Err(error) = &cleanup {
        eprintln!("Could not delete example version {name}: {error}");
    }
    transfer?;
    cleanup?;
    Ok(())
}

#[cfg(not(feature = "unstable-data-plane"))]
fn main() {
    eprintln!("Enable the unstable-data-plane feature to run this example.");
}
```

Each subsequent Rust block is a function extracted from [usage_workflows.rs](../examples/usage_workflows.rs), with its shared imports shown for clarity. Supply a client and IDs from your application; functions are examples, not automatic setup or cleanup. They may create or modify real resources when called. The companion file compiles with `--features unstable-data-plane`.

## Work with buckets

`client.buckets()` returns a `BucketsClient`. Use `get`, `list`, `create`, `update`, and `delete` with the types in [buckets](../src/buckets/mod.rs). Creation first looks for the name and returns an existing bucket without applying creation attributes. Inspect `CreatedBucket.existed`. With `BucketUpdate`, supply only settings you intend to change.

A bucket name identifies the bucket to people; operations such as uploads take its `BucketId`. Listing is constrained by the authorization granted to the key. When updating configuration, choose only the fields you mean to change and consider revision-based concurrency when another actor might update the bucket.

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn buckets(client: &Client, name: &str) -> Result<(), Error> {
    let bucket = client.buckets().get(name).await?;
    println!("Bucket {}: {}", bucket.bucket_name, bucket.bucket_id);
    Ok(())
}
```

## Upload files

`client.files().upload` accepts an `UploadBody`, bucket ID, name and `UploadOptions`. Use `Bytes` for small in-memory content or `UploadFile::open` for a replayable local file. Inspect `UploadResult::whole_file_verification()` to distinguish verified from unavailable whole-file verification. [Upload API](../src/files/upload.rs)

Set `part_size` and `concurrency` for multipart transfers. The SDK buffers parts, so account for concurrency multiplied by part size. Non-final parts must satisfy the B2 minimum.

The following example opens a local file and selects a part size and concurrency. It enables resume so a compatible unfinished transfer can be reused. The returned result contains the file version and an explicit whole-file verification state; do not treat unavailable verification as a checksum match.

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn upload(client: &Client, bucket: &BucketId, path: &Path, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let source = UploadFile::open(path).await?;
    let options = UploadOptions::default().with_part_size(10_000_000).with_concurrency(2).with_resume(true);
    let result = client.files().upload(bucket, name, source, options).await?;
    println!("Whole-file verification: {:?}", result.whole_file_verification());
    Ok(())
}
```

### Resume a failed multipart upload

Use `UploadOptions::with_resume(true)` with a replayable source and the original part layout and metadata. Resume verifies compatibility before reusing parts. SSE-C resume also needs a stable matching customer key ID. Keep the original source unchanged. An error can expose an unfinished ID through `Error::orphaned_file_id()`. [Resume implementation](../src/files/large_upload.rs)

Keep the original file and options stable between attempts. Resume applies to multipart uploads, and a mismatch can cause an error rather than reuse. A lost response can leave an uncertain remote outcome; inspect errors before retrying or cleaning up.

### Stream uploads

A single-pass source can be wrapped in `UploadStream`; its stream must yield byte chunks in the form required by `UploadStream::new`. This avoids holding the entire input in application memory, but the SDK buffers parts and needs a part’s bytes for an upload attempt. Budget for up to concurrency times part size. If the source cannot be replayed, the SDK cannot recreate arbitrary earlier data.

### Cancel failed uploads

`UploadStream::new` wraps a single-pass stream. A source that cannot be reopened may be unable to retry a failed read. If a whole-file SHA-1 is unavailable, the result reports whole-file verification as unavailable. Parts carry their own checksums.

Multipart cleanup depends on the upload options and source. A known-length replayable upload with resume enabled remains unfinished after failure or cancellation so it can be resumed. For fresh non-replayable or unknown-length sources, cancellation on failure is best effort; on future drop it also depends on the runtime remaining available. There is no public general-purpose upload cancellation handle or high-level cancel/list-unfinished method. Inspect an unfinished ID reported on an error and use the appropriate Native API operation for manual recovery. Compose and sync have their own cancellation handles. [Upload API](../src/files/upload.rs)

## Download files

Read by bucket name and object name for the currently visible version, or by file ID for an exact version. Both methods return an async reader. Consume the reader and handle I/O errors before inspecting the verification status; obtaining a reader alone does not prove that the transfer completed.

### Download a version by file ID

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn download(client: &Client, id: &FileId) -> Result<(), Box<dyn std::error::Error>> {
    use b2_sdk::files::download::DownloadOptions;
    use tokio::io::AsyncReadExt;
    let options = DownloadOptions::default().with_progress(|done, total| println!("{done} / {total:?}"));
    let mut reader = client.files().download_by_id(id, options).await?;
    let mut body = Vec::new();
    reader.read_to_end(&mut body).await?;
    println!("Read {} bytes; verification: {:?}", body.len(), reader.verification());
    Ok(())
}
```

The example collects the full body in memory for clarity. For large files, copy or read incrementally into an appropriate destination. `DownloadOptions::with_range` requests a range; range reads can leave whole-file verification unavailable. The SDK also exposes `head_by_id` and `head_by_name` for metadata without downloading the body.

### Report upload and download progress

`UploadOptions::with_progress`, `DownloadOptions::with_progress`, and parallel download options accept callbacks receiving bytes completed and a total. The total is `Option<u64>`: `None` means unknown, and `Some(len)` is the known length (including `Some(0)` for an empty body). Treat callbacks as observations, not proof of completion: inspect the operation result and verification state. Avoid blocking a callback or placing credentials in progress logs.

## Manage files

`list_names` and `list_versions` return streams; consume them and handle errors. `ListOptions` configures prefix, delimiter and page size. Folder entries are listing prefixes, not file versions. Use `info_by_id` or `info_by_name` for metadata, `hide` to create a hide marker, `reveal` to remove a current marker, and `delete_version` to delete a specific ID and name. [Files API](../src/files/mod.rs)

The following stream prints visible file names and virtual folder entries. Iteration itself can fail after earlier pages were returned; handle each `Result` instead of assuming a successful initial call means all pages succeeded.

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn list(client: &Client, bucket: &BucketId) -> Result<(), Error> {
    use b2_sdk::files::{FileEntry, ListOptions};
    use futures_util::StreamExt;
    let stream = client.files().list_names(bucket, ListOptions::default().with_prefix("docs/").with_page_size(100))?;
    futures_util::pin_mut!(stream);
    while let Some(entry) = stream.next().await {
        match entry? {
            FileEntry::File(file) => println!("{}", file.file_name),
            FileEntry::Folder(name) => println!("folder: {name}"),
            _ => {}
        }
    }
    Ok(())
}
```

| Operation | Effect |
| --- | --- |
| `list_names` | Lists visible names. |
| `list_versions` | Lists versions and hide markers. |
| `info_by_id`, `info_by_name` | Retrieves metadata without downloading content. |
| `hide`, `reveal` | Creates a hide marker or removes an appropriate current marker. |
| `delete_version` | Permanently deletes the specified version, subject to lock rules. |

An unfinished large upload is not returned by `info_by_id`: the service returns not-found. Use [`FilesClient::list_unfinished_large_files`](../src/files/large_upload.rs) to list unfinished uploads and [`FilesClient::cancel_large_file`](../src/files/large_upload.rs) to cancel them. A delimiter folder is a listing prefix, not a stored file.

## Copy files server-side

`FilesClient::copy` copies a source file ID to a destination bucket and name. `CopyOptions` supports a range, metadata and source/destination SSE-C settings. Copy permissions and service limits apply. [Copy API](../src/files/copy.rs)

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn copy(client: &Client, source: &FileId, bucket: &BucketId, name: &str) -> Result<(), Error> {
    use b2_sdk::files::copy::CopyOptions;
    let version = client.files().copy(source, bucket, name, CopyOptions::default()).await?;
    println!("Copied version {}", version.file_id);
    Ok(())
}
```

A copy creates a new destination version. A lost response can make its outcome uncertain, so blindly retrying can create another version. Source and destination may require separate SSE-C keys; use `CopyOptions` to specify them and to choose any range or metadata replacement.

### Compose a large file from uploaded and copied parts

`FilesClient::compose` combines `ComposePart::upload` and `ComposePart::copy` parts. Configure content type, checksum, retention, legal hold or `ComposeCancellation` with `ComposeOptions`. Part ordering and B2 multipart size rules matter. [Compose API](../src/files/compose.rs)

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn compose(client: &Client, source: FileId, bucket: &BucketId, name: &str) -> Result<(), Error> {
    use b2_sdk::files::compose::{ComposeOptions, ComposePart};
    use b2_sdk::files::copy::CopyRange;
    let parts = vec![ComposePart::copy(source.clone(), Some(CopyRange::new(0, 4_999_999)?)), ComposePart::copy(source, None)];
    let version = client.files().compose(bucket, name, parts, ComposeOptions::default()).await?;
    println!("Composed version {}", version.file_id);
    Ok(())
}
```

This example copies the first 5,000,000 bytes and then the whole source as two ordered parts; the source must be at least 5,000,000 bytes. Compositions can also mix copy and uploaded parts. Observe B2’s part size and count constraints. A `ComposeCancellation` requests cancellation, but a lost finish response can make the remote outcome uncertain. Do not assume that an error proves no version was created.

## Sync a local directory

`sync` uploads a local directory under a destination prefix. `SyncOptions` selects a comparator, concurrency, cancellation and dry-run mode. Inspect `SyncResult` for uploaded, unverified, skipped and failed paths. On failure, `SyncError::result()` retains partial results. The implementation supports Linux, macOS and Windows; other platforms return an unsupported-platform error. [Sync API and example](../src/sync/mod.rs)

Start with a dry run and inspect the planned result before enabling writes. Sync uploads under a remote prefix; it does not imply a general bidirectional mirror or automatic remote deletion. The SHA-1 comparator and metadata availability affect whether a file can safely be skipped.

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn plan_sync(client: &Client, bucket: &BucketId, root: &Path) -> Result<(), b2_sdk::sync::SyncError> {
    use b2_sdk::sync::{sync, Comparator, SyncOptions};
    let options = SyncOptions::default().with_compare(Comparator::Sha1).with_dry_run(true);
    let result = sync(client, bucket, "backup/", root, options).await?;
    println!("Would upload {} files; skip {}", result.uploaded().len(), result.skipped().len());
    Ok(())
}
```

On an error, inspect `SyncError::result()` for completed, skipped and failed paths. A cancellation request is cooperative; completed operations remain completed. Check local permissions and available bandwidth before running against a production directory.

## Manage application keys

`client.keys().create`, `list` and `delete` manage keys. Build `CreateKeyOptions` with capabilities and optional bucket, prefix and lifetime restrictions. Listed `Key` values expose capabilities; a created key's secret is sensitive and is not returned by later listing. The client does not expose a general public accessor for the current session's full capability list. `allowed_bucket_ref` provides a narrower trusted bucket identity when available. [Keys](../src/keys.rs) · [Client](../src/client.rs)

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn list_keys(client: &Client) -> Result<(), Error> {
    use futures_util::StreamExt;
    let stream = client.keys().list(None)?;
    futures_util::pin_mut!(stream);
    while let Some(key) = stream.next().await {
        let key = key?;
        println!("{}: {:?}", key.key_name, key.capabilities);
    }
    Ok(())
}
```

Creation requires key-management permissions. Select the smallest set of capabilities and restrictions needed, capture the created secret securely at creation, and revoke keys that are no longer required. Listing keys is a stream: a later page may still fail.

### Inspect capabilities before acting

The capabilities on a returned `Key` describe that key. They are not a universal preflight API for the active client; the current session does not expose a full public capability list. Handle authorization errors from actual operations and avoid inferring account-wide permissions from bucket visibility.

## Configure bucket replication

Preview bucket APIs include typed replication configuration, rules, source and destination types. `setup_replication` and `replication_status` provide a higher-level setup and inspection path. Suitable source and destination permissions are required. Successful configuration does not by itself prove object delivery. [Replication types](../src/buckets/replication.rs) · [Helpers](../src/buckets/replication_helper.rs)

Replication configuration identifies source and destination rules and may require administrative capabilities on both sides. Inspect existing settings before updating them, especially if more than one process manages rules. A successful setup reports configuration, not proof that a particular file has arrived at the destination; verify delivery separately.

## Encrypt files server-side

`UploadOptions::with_sse_b2()` selects SSE-B2. Omitting an upload encryption setting inherits the bucket default. Configure a bucket default with `DefaultServerSideEncryption::sse_b2()`.

For SSE-C, create a `SseCustomerKey` from 32 bytes and provide it to each upload, download or keyed HEAD operation that needs it. Preserve the original secret. Copy can use separate source and destination keys. Key IDs are caller-supplied labels, not derived from the key. [Encryption API](../src/encryption.rs) · [Encryption contract](b2-contracts.md)

### SSE-B2

SSE-B2 asks B2 to manage encryption keys. Use `UploadOptions::with_sse_b2()` for an individual upload, or configure the bucket default when appropriate. Omitting an override lets the bucket default apply.

### SSE-C

For customer-managed encryption, retain the 32-byte key securely and supply the same key when reading the object. The SDK does not store the customer’s original key for later recovery. The example accepts key bytes from the caller; do not substitute a hard-coded key in production.

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn encrypted_upload(client: &Client, bucket: &BucketId, key: [u8; 32]) -> Result<(), Error> {
    use b2_sdk::encryption::SseCustomerKey;
    use bytes::Bytes;
    let options = UploadOptions::default().with_customer_key(SseCustomerKey::new(key));
    client.files().upload(bucket, "private.txt", Bytes::from_static(b"private"), options).await?;
    Ok(())
}
```

Provide the same stable key ID for multipart resume when using a key ID. Losing the key makes the corresponding encrypted data inaccessible; never log it or include it in the source code.

## Apply Object Lock and legal hold

For an Object Lock-enabled bucket, `UploadOptions::with_retention` and `legal_hold` set file protection. `update_retention` and `update_legal_hold` modify an existing version when the caller has permission. Governance bypass requires the explicit `BypassGovernance` marker; compliance retention and legal holds have their own service rules. Review server policy before creating protected versions. [Retention](../src/files/retention.rs) · [Legal hold](../src/files/legal_hold.rs)

Object Lock requires an appropriately configured bucket and suitable application-key capabilities. Set a retention deadline and mode deliberately, and understand whether governance bypass is permitted. Legal hold and retention are separate protections; clearing one does not necessarily remove the other. Protected versions may not be deletable during example cleanup.

## Configure event notifications

Bucket notification-rule methods read and replace rules. `update_rules` offers a read/modify/write helper; review concurrency behavior before using multiple writers. The preview `notifications::verify_and_parse` verifies a webhook signature over the exact raw request body before parsing. Limit the input body and keep the signing secret private. Parsing alone does not authenticate an event. [Bucket rules](../src/buckets/notifications.rs) · [Webhook verification](../src/notifications.rs)

Rules describe destination and event filtering. Replacing a rule set can overwrite concurrent changes, so coordinate writers and inspect the current configuration. Rule registration does not establish that an endpoint has received or processed an event.

### Verify incoming webhook signatures

Verify the signature against the exact raw bytes before parsing or modifying the body. Reject invalid signatures and bound the HTTP request body at your server; the helper does not replace endpoint authentication or replay policy.

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

fn webhook(body: &[u8], signature: &str, secret: Vec<u8>) -> Result<usize, b2_sdk::notifications::WebhookError> {
    use b2_sdk::notifications::{verify_and_parse, WebhookSecret};
    let events = verify_and_parse(body, signature, &WebhookSecret::new(secret))?;
    Ok(events.len())
}
```

## Share files with a download authorization

`client.urls().auth_token` obtains a prefix-scoped download token, and `auth_url` builds an authorized URL. `DownloadToken` and `AuthorizedUrl` wrap secrets; expose them only at the request boundary and do not log them. These are Native API URLs, not S3 presigned URLs. [URL API](../src/urls.rs)

The token is a bearer credential for the selected prefix and lifetime. Share it only over a secure channel with the intended recipient, and avoid printing either the token or an authorized URL.

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn token(client: &Client, bucket: &BucketId) -> Result<(), Error> {
    use std::time::Duration;
    let token = client.urls().auth_token(bucket, "public/", Duration::from_secs(3600)).await?;
    // Send token.expose() only to the intended recipient over a secure channel.
    let _ = token;
    Ok(())
}
```

## Persist authorization across restarts

Pass an `Arc<FileSessionStore>` to `ClientOptions::with_session_store` to persist authorization data. The client validates cached sessions and can reauthorize when appropriate. Treat the store as sensitive credential material and protect its path. Check `Client::take_persistence_warnings` for persistence failures after initialization. [Session stores](../src/auth/store.rs)

```rust
use b2_sdk::{Client, Error, UploadFile, UploadOptions};
use b2_sdk::types::{BucketId, FileId};
use std::path::Path;

async fn session(id: String, key: String, path: &Path) -> Result<Client, Error> {
    use b2_sdk::{ClientOptions, FileSessionStore};
    use std::sync::Arc;
    let options = ClientOptions::new().with_session_store(Arc::new(FileSessionStore::new(path)));
    Client::new(id, key, options).await
}
```

The store contains sensitive session data. Choose a protected path, manage its lifecycle, and inspect persistence warnings rather than assuming that a successful authorization also persisted successfully. Session persistence is an optimization; applications must still handle authorization failures.

## Import only the packages you need

Import `Client` and `ClientOptions` from `b2_sdk`; feature-specific types live in modules such as `b2_sdk::files`, `b2_sdk::keys` and `b2_sdk::notifications`. The default feature supplies the HTTP backend. Disable default features only when providing a suitable `HttpTransport`; enable `simulator` separately for the in-crate test backend.

Rust uses Cargo features rather than Go-style separate importable packages. The SDK has modules under one crate, with data-plane modules and associated wire types gated together by `unstable-data-plane`. `reqwest-backend` is enabled by default; disabling it makes the application responsible for supplying a transport. Cargo features are additive across the dependency graph.

## Use S3-compatible tooling

This SDK speaks the B2 Native API. Applications that need AWS SDK interfaces or S3 Signature Version 4 should use an S3-compatible client configured for B2's S3 endpoint. This crate does not expose an S3 client or S3 presigned-URL API.

Use the B2 S3 endpoint and credentials with an AWS-compatible SDK or tool for S3 workflows. The Rust SDK’s Native API URLs and bearer download tokens are not interchangeable with S3 presigned URLs.

## Configure reliability and security

The client applies retry and authorization-refresh behavior. Upload and multipart-finish retries have operation-specific rules; check the final result. `ClientOptions::with_transport` injects an `HttpTransport`, and `with_user_agent_suffix` appends an application identifier. `with_danger_accept_any_host` is intended for the simulator and must not be used for production endpoints. The crate does not expose a Blazer-style verbose logging switch. Avoid logging tokens, authorized URLs, keys or untrusted response bodies. [Transport](../src/transport/mod.rs) · [Retry](../src/retry/mod.rs)

### Retry behavior

Retries are operation-specific. A retryable error does not prove that an earlier request had no effect: a lost response after a mutating operation can leave an unknown outcome. Consult the operation’s contract and reconcile state before repeating non-idempotent work.

### Identify your traffic and supply a custom transport

`ClientOptions::with_user_agent_suffix` identifies your application; `ClientOptions::with_transport` accepts an `Arc<dyn HttpTransport>`. Custom transports are responsible for honoring the trait’s streaming and error contracts. Host validation is a security boundary; do not opt into `with_danger_accept_any_host` for production.

### Troubleshoot with verbose logging

The crate does not provide a Blazer-style verbose logging control. Instrument application-level operation outcomes without exposing credentials, authorized URLs, customer keys, or raw untrusted server messages. Avoid assuming another SDK’s logging environment variables are supported here.

## Handle errors

`Error::kind`, `status`, `b2_code`, `is_not_found`, `is_conflict`, `is_retryable` and `is_lock_refusal` provide structured information. A retryable classification is not permission to blindly repeat every operation: consider idempotency and unknown outcomes. Check `orphaned_file_id` when multipart cleanup reports an unfinished upload and pass the ID to [`FilesClient::cancel_large_file`](../src/files/large_upload.rs). [Error API](../src/error.rs)

Use structured methods rather than matching human-readable text. `is_not_found` can support a missing-object branch; `is_lock_refusal` can distinguish a lock-related refusal. Status and B2 code may be absent for local or transport errors. Keep the error available for diagnosis while avoiding disclosure of secret-bearing application data.

## Test without a network

Enable `simulator` and inject `transport::Simulator` using `ClientOptions::with_transport`. The simulator can seed buckets, record calls and script failures. It models a subset of B2 and does not prove live permissions or service behavior. The SDK's [tests](../tests) illustrate the supported seam. Use `with_danger_accept_any_host` only for this controlled test setup.

Enable both `simulator` and `unstable-data-plane` to exercise preview operations against the in-crate backend. The simulator is an `HttpTransport`, so inject it through `ClientOptions`. It models a subset of service behavior and returns unsupported errors for unmodeled operations. Offline success is useful for application logic, but does not demonstrate live permissions, billing, delivery or exact service fidelity.

## Runtime support

The crate declares Rust **1.88** as its minimum and uses edition 2024. Async operations use Tokio; choose a runtime configuration suited to your application. Directory sync supports Linux, macOS and Windows and reports an unsupported platform elsewhere. Confirm the minimum version and target support for the revision you deploy.

## Upgrading and breaking changes

The SDK is pre-release and the `unstable-data-plane` feature marks preview APIs. Pin an exact revision or release, review the [changelog](../CHANGELOG.md), and compile and run your tests before upgrading. Revisit retry, data protection and permissions assumptions when changing revisions; API compatibility alone does not verify live service behavior.

## Capabilities reference

The table is a task-oriented crosswalk of the exposed surface, not a claim that every endpoint or method has a worked example. Preview means `unstable-data-plane`; default means the item is available without that feature. Consult the linked source for signatures, validation and additional types.

| Capability | Primary entry points | Availability and limits | Example coverage |
| --- | --- | --- | --- |
| Client and authorization | `Client::new`, `ClientOptions`, `FileSessionStore` | Default; async authorization and optional session persistence. | First transfer; session. |
| Buckets | `BucketsClient::{get,list,create,update,delete}` | Default CRUD; advanced settings use preview. | Bucket lookup. |
| Objects and metadata | `FilesClient::{list_names,list_versions,info_by_id,info_by_name,hide,reveal,delete_version}` | Preview; stream errors may occur after earlier pages. | Listing. |
| Uploads | `upload`, `UploadFile`, `UploadStream`, `UploadOptions` | Preview; source replayability and verification matter. | File and SSE-C upload. |
| Downloads | `download_content`, `download_by_id`, `head_by_name`, `head_by_id`, `parallel_download` | Preview; read to completion and inspect verification. | Download by ID. |
| Keys | `KeysClient::{create,list,delete}`, `CreateKeyOptions`, `Key` | Preview; created key secret requires careful handling. | List capabilities. |
| Private downloads | `UrlClient::{auth_token,auth_url}`, `DownloadToken` | Preview; token is a bearer credential. | Prefix token. |
| Copy and compose | `copy`, `ComposePart`, `ComposeOptions`, `compose` | Preview; part constraints and uncertain outcomes apply. | Copy and compose. |
| Replication | `ReplicationConfiguration`, `setup_replication`, `replication_status` | Preview; setup does not prove delivery. | Reference only. |
| Sync | `sync`, `SyncOptions`, `SyncResult` | Preview; supported desktop/server platforms; partial result on error. | Dry run. |
| Encryption | `SseCustomerKey`, `UploadOptions::with_sse_b2`, `customer_key` | Preview; retain customer keys. | SSE-C upload. |
| Object Lock | `FileRetention`, `update_retention`, `update_legal_hold` | Preview; bucket configuration and service permissions apply. | Reference only. |
| Notifications | `notification_rules`, `set_notification_rules`, `verify_and_parse` | Preview; verify raw payload before parsing. | Signature and event parsing. |
| Progress | upload, download and parallel-download option callbacks | Preview; progress is not a success result. | Download progress. |
| Errors and retries | `Error`, `ErrorKind`, `retry` | Default; operation-specific semantics. | Reference only. |
| Transport and testing | `HttpTransport`, `Simulator` | Default transport seam; simulator requires `simulator`. | Reference only. |
| Low-level Native calls | `Client::post_json`, `Client::send_api` | Default; callers own request and response handling. | Reference only. |
| S3, standalone CLI, verbose switch | None in this crate | Use a separate S3-compatible tool where needed. | Not supported. |

## Learn more

- [SDK README](../README.md), [source](../src/lib.rs), and [changelog](../CHANGELOG.md).
- [B2 contracts and recorded service behavior](b2-contracts.md).
- [Testing guide](testing.md) and [product specifications](product-specs/README.md).
- [B2 Native API documentation](https://www.backblaze.com/apidocs/introduction-to-the-b2-native-api).
- [B2 S3 Compatible API](https://www.backblaze.com/docs/cloud-storage-s3-compatible-api).

## Notes for the doc writers (not for publication)

The task order follows the Go guide while describing Rust’s async, error and feature model. Reference-only entries are marked in the table; they should not be presented as live-verified examples. Before publication, refresh the source pin and release status, have service owners review Object Lock, replication, notification and SSE-C guidance, and run appropriate examples with scoped credentials in dedicated resources. Do not infer support or an SLA from this draft.

## Example verification (editorial; not for publication)

The checked-in first-transfer example and companion workflow functions are compiled with Cargo; see the PR verification results for exact commands and outcomes. The default build checks feature-disabled fallback paths, while `--features unstable-data-plane` checks the transfer code and all companion functions. `cargo test --doc --all-features` checks crate doctests. Compilation does not execute these functions or prove live behavior, account permissions, cleanup, replication delivery, or webhook delivery. No live B2 run is claimed by this draft.

## Editorial source links (retain useful links; remove this index if the CMS generates one)

The source pin above identifies the API revision audited for this guide. Start with [client](../src/client.rs), [buckets](../src/buckets/mod.rs), [files](../src/files/mod.rs), [uploads](../src/files/upload.rs), [downloads](../src/files/download.rs), [keys](../src/keys.rs), [sync](../src/sync/mod.rs), [notifications](../src/notifications.rs), and [feature declarations](../Cargo.toml). The repository-relative links follow the reader’s checkout; use commit-pinned URLs when publishing a versioned page.
