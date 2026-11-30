//! The B2 error response body.

use serde::{Deserialize, Serialize};

/// A B2 error body. Every field is optional because a proxy or outage page may omit any of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ErrorBody {
    /// HTTP status echoed in the body.
    pub status: Option<i64>,
    /// Machine-readable B2 code.
    pub code: Option<String>,
    /// Human-readable message.
    pub message: Option<String>,
}
