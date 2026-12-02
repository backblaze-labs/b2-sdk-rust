# Backblaze B2 SDK for Rust

[![CI](https://github.com/backblaze-labs/b2-sdk-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/backblaze-labs/b2-sdk-rust/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A Rust SDK for [Backblaze B2 Cloud Storage](https://www.backblaze.com/cloud-storage).

> **Status: pre-release.** The crate is being designed and is not yet published. The scope is
> tracked in [`intent/initial-rust-sdk/`](intent/initial-rust-sdk/intent.md).

## Preview APIs

File operations, application-key management, and native download URLs are experimental and
require the off-by-default `unstable-data-plane` Cargo feature. These APIs may change before release:

```toml
b2-sdk = { version = "0.0.0", features = ["unstable-data-plane"] }
```

The crate is not yet published; use a local checkout while developing.

Name-based download and download-URL APIs reject names with a `.` or `..` path segment. [B2 uses flat file names](https://www.backblaze.com/docs/cloud-storage-files), but [URL parsers normalize dot segments](https://url.spec.whatwg.org/#path-state),
which could address a different object or bucket. Use the B2 download-by-ID API for such names.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Report security issues privately as described in
[SECURITY.md](SECURITY.md). Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

[MIT](LICENSE)
