//! Permanent deletion of one exact file version.
use crate::error::Error;
use crate::files::FilesClient;
use crate::types::FileId;
use bytes::Bytes;
use serde::Deserialize;

/// Explicitly request governance-retention bypass. The application key must hold the required
/// capability; this does not bypass compliance retention or a legal hold. The SDK emits no
/// audit log; applications are responsible for recording bypass requests.
#[derive(Debug, Clone, Copy)]
pub struct BypassGovernance;

/// Options for permanent deletion; bypass is omitted unless explicitly requested.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct DeleteVersionOptions {
    bypass_governance: bool,
}
impl DeleteVersionOptions {
    /// Request governance bypass for this deletion.
    pub fn with_bypass_governance(mut self, _marker: BypassGovernance) -> Self {
        self.bypass_governance = true;
        self
    }
}

/// Identity of the version deleted by B2.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct DeletedVersion {
    /// Deleted file version ID.
    pub file_id: FileId,
    /// Deleted file name.
    pub file_name: String,
}
impl FilesClient {
    /// Permanently delete exactly one version. This cannot be undone. Governance bypass is
    /// opt-in and cannot override compliance retention or a legal hold. A missing version returns
    /// a classified error. After a retry, not-found may mean the first request already succeeded.
    pub async fn delete_version(
        &self,
        id: &FileId,
        name: &str,
        options: DeleteVersionOptions,
    ) -> Result<DeletedVersion, Error> {
        if name.is_empty() {
            return Err(Error::invalid_config("file name must not be empty"));
        }
        let mut body = serde_json::json!({"fileId": id, "fileName": name});
        if options.bypass_governance {
            body["bypassGovernance"] = true.into();
        }
        let body = serde_json::to_vec(&body)
            .map_err(|_| Error::serialization("encoding version deletion"))?;
        let response = self
            .client
            .send_api("b2_delete_file_version", Bytes::from(body))
            .await
            .map_err(Error::mark_delete_refusal)?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response).mark_delete_refusal());
        }
        let deleted: DeletedVersion = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing version deletion response"))?;
        if deleted.file_id != *id || deleted.file_name != name {
            return Err(Error::serialization(
                "version deletion response identity mismatch",
            ));
        }
        Ok(deleted)
    }
}

#[cfg(test)]
#[path = "files_delete_version_tests.rs"]
mod files_delete_version_tests;

#[cfg(test)]
#[path = "bypass_governance_tests.rs"]
mod bypass_governance_tests;
