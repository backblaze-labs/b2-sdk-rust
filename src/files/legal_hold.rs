//! Legal hold is independent of retention and cannot be bypassed by governance bypass.
use crate::error::Error;
use crate::files::{FileInfo, FilesClient};
use crate::types::FileId;
pub use crate::types::LegalHold;
use crate::types::bucket::ReadAuthorized;
use crate::types::file::FileVersion;
use bytes::Bytes;
use serde_json::{Value, json};

/// Read state of a file version's legal hold. An unreadable hold is not off.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LegalHoldState {
    /// An on, off, or future service-reported value.
    Known(LegalHold),
    /// The service reports no hold setting.
    Unset,
    /// The caller may not read this setting.
    Unauthorized,
}
/// The identity and service-reported hold after an update.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct UpdatedLegalHold {
    /// Updated version ID.
    pub file_id: FileId,
    /// Updated file name.
    pub file_name: String,
    /// Updated service-reported hold.
    pub legal_hold: LegalHold,
}
fn parse_envelope(envelope: &ReadAuthorized) -> Result<LegalHoldState, Error> {
    if !envelope.is_client_authorized_to_read {
        return Ok(LegalHoldState::Unauthorized);
    }
    match &envelope.value {
        None | Some(Value::Null) => Ok(LegalHoldState::Unset),
        Some(Value::String(value)) => Ok(LegalHoldState::Known(LegalHold::from(value.clone()))),
        Some(_) => Err(Error::serialization("invalid legal hold value")),
    }
}
impl FileInfo {
    /// Decode the hold. `None` means B2 omitted the field; it does not imply off.
    pub fn legal_hold_state(&self) -> Result<Option<LegalHoldState>, Error> {
        self.legal_hold.as_ref().map(parse_envelope).transpose()
    }
}
impl FileVersion {
    /// Decode the hold from a listing. `None` means B2 omitted the field.
    pub fn legal_hold_state(&self) -> Result<Option<LegalHoldState>, Error> {
        self.legal_hold.as_deref().map(parse_envelope).transpose()
    }
}
impl FilesClient {
    /// Set a hold on or off for one exact version. A held version cannot be deleted. The hold is
    /// independent of retention and governance bypass cannot remove it. A successful write may
    /// have occurred even if a malformed service response cannot be parsed.
    pub async fn update_legal_hold(
        &self,
        id: &FileId,
        name: &str,
        hold: LegalHold,
    ) -> Result<UpdatedLegalHold, Error> {
        if name.is_empty() {
            return Err(Error::invalid_config("file name must not be empty"));
        }
        if matches!(hold, LegalHold::Unknown(_)) {
            return Err(Error::invalid_config("unknown legal hold"));
        }
        let body = serde_json::to_vec(&json!({"fileId":id,"fileName":name,"legalHold":hold}))
            .map_err(|_| Error::serialization("encoding legal hold update"))?;
        let response = self
            .client
            .send_api("b2_update_file_legal_hold", Bytes::from(body))
            .await?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response));
        }
        let data: Value = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing legal hold response"))?;
        if data.get("fileId").and_then(Value::as_str) != Some(id.as_str())
            || data.get("fileName").and_then(Value::as_str) != Some(name)
        {
            return Err(Error::serialization(
                "legal hold response identity mismatch",
            ));
        }
        let hold = data
            .get("legalHold")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::serialization("invalid legal hold response"))?;
        Ok(UpdatedLegalHold {
            file_id: id.clone(),
            file_name: name.to_owned(),
            legal_hold: LegalHold::from(hold.to_owned()),
        })
    }
}

#[cfg(test)]
#[path = "object_lock_legal_hold_tests.rs"]
mod object_lock_legal_hold_tests;
