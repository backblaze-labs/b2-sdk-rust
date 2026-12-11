//! Shared fixture loader; `client-simulator` reuses it.
#![allow(dead_code)]

use serde_json::Value;
use std::path::PathBuf;

/// Every v4 fixture file stem.
pub const FIXTURES: &[&str] = &[
    "authorize_account_master",
    "authorize_account_single_bucket",
    "authorize_account_multi_bucket",
    "authorize_account_deleted_bucket",
    "upload_url",
    "upload_file",
    "list_file_names",
    "list_buckets",
    "error",
];

/// Path of a fixture file.
pub fn path(name: &str) -> PathBuf {
    if name == "authorize_account_master" {
        return PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src/transport/fixtures/authorize_account_master.json");
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/v4")
        .join(format!("{name}.json"))
}

/// Raw fixture text.
pub fn text(name: &str) -> String {
    std::fs::read_to_string(path(name)).unwrap_or_else(|e| panic!("fixture {name}: {e}"))
}

/// Fixture parsed as JSON (object keys sort on comparison).
pub fn json(name: &str) -> Value {
    serde_json::from_str(&text(name)).unwrap()
}
