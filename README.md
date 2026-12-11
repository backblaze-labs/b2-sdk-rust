# Backblaze B2 SDK for Rust

[![CI](https://github.com/backblaze-labs/b2-sdk-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/backblaze-labs/b2-sdk-rust/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A Rust SDK for [Backblaze B2 Cloud Storage](https://www.backblaze.com/cloud-storage).

> **Status: pre-release.** The crate is unpublished. The [feature specs](docs/product-specs/README.md)
> describe the current scope. See the [release prerequisites](RELEASE.md#human-prerequisites)
> for publication requirements. **TODO (Backblaze release maintainer)** — choose and reserve
> the crates.io crate name before publication.

Minimum supported Rust version: **1.88.0**.

## Preview APIs

File operations, application-key management, native download URLs, transfer progress, sync,
file encryption, and notification APIs require the off-by-default `unstable-data-plane` Cargo feature.
Some bucket settings also use this feature. The gate also covers the file and upload URL wire
responses and the retry helpers for uploads and multipart finish. Generic retry and HTTP
transport APIs are part of the foundation. Preview APIs may change before release:

```toml
b2-sdk = { version = "0.0.0", features = ["unstable-data-plane"] }
```

The crate is not yet published; use a local checkout while developing.

Name-based downloads preserve `.` and `..` segments because [B2 uses flat file names](https://www.backblaze.com/docs/cloud-storage-files). Native URL strings also preserve them, but [some URL parsers normalize dot segments](https://url.spec.whatwg.org/#path-state), which can address a different object or bucket. Send native URLs with a client that preserves the raw path; otherwise use download-by-ID.

SSE-B2 can be selected for an upload with `UploadOptions::default().with_sse_b2()` or set as a bucket
default with `DefaultServerSideEncryption::sse_b2()`. Omitting an upload encryption option inherits
the bucket default; it does not disable encryption. For SSE-C, provide a `SseCustomerKey` on each
request and keep the original key safe; keyed metadata reads use `head_by_id` or `head_by_name`.
These file APIs require `unstable-data-plane`.

Upload, download, and parallel-download options accept an optional `with_progress` callback. Updates
may coalesce, and the terminal update can accompany an error; check the transfer result. Unknown
lengths use `-1`. A callback panic disables further callbacks, and forced cancellation initiates
the terminal callback asynchronously.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Report security issues privately as described in
[SECURITY.md](SECURITY.md). Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

[MIT](LICENSE)
