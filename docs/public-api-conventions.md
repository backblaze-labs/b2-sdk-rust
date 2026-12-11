# Public API conventions (0.2.0)

Bucket arguments follow the B2 wire contract, rather than superficial symmetry between method names.
`FilesClient::info_by_name(&BucketId, ...)` uses `b2_list_file_names`, which requires `bucketId`.
`FilesClient::head_by_name(&BucketName, ...)` addresses `/file/<bucketName>/<name>` and requires the name.
Keep these types distinct; do not substitute one for the other. A combined bucket handle is deferred.

Builder setters consume `mut self`, return `Self`, and use `with_<field>()`. Read-only getters use
`<field>()`, returning borrowed data (`&T` / `Option<&T>`, including slices) or copied scalar values.
Constructors, terminal `build()`, operations, and conversions such as `into_version()` keep their names.
Fallible validation helpers such as `with_cors_rules()` retain their `Result<Self, Error>` return.
Options with public fields continue to expose those fields directly; this release adds no redundant getters.
Lifecycle `set_*` mutators are replaced by consuming setters; retain the return value when updating a rule.
Wire field names and serialization are unchanged.

Transfer callbacks take `Fn(u64, Option<u64>) + Send + Sync + 'static`: bytes transferred and total bytes.
`None` means unknown; `Some(0)` means a known empty body. Upload, download, and parallel-download options
use `with_progress()` like other setters.

Foundation constructors and codec functions return the root `Error`. Invalid caller configuration maps
to `InvalidConfig`; malformed SHA-1 wire representations map to `Serialization`. `SessionStoreError`
converts to `SessionStore`, preserving the source without printing store diagnostics. `WebhookError::EmptySecret`
converts to `InvalidConfig`; rejected signatures, oversized bodies and malformed payloads convert to
`Serialization`. Both standalone errors remain inspectable through `std::error::Error::source()`.
`NotificationUpdateError<E>` remains generic and standalone.

This is a breaking 0.2.0 migration. The individual Changie fragments enumerate renamed and retyped APIs;
0.1.0 patch notes must not batch these entries.
