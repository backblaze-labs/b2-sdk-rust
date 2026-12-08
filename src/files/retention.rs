//! File-version Object Lock retention. Compliance retention cannot be shortened or removed.
use crate::error::Error;
use crate::files::{FileInfo, FilesClient};
use crate::types::bucket::ReadAuthorized;
use crate::types::file::FileVersion;
use crate::types::{FileId, RetentionMode};
use bytes::Bytes;
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// An absolute retention setting. The time is measured in milliseconds since the Unix epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileRetention {
    /// Governance or compliance mode. Unknown modes can be read but cannot be sent.
    pub mode: RetentionMode,
    /// Absolute retention expiration time.
    pub retain_until: SystemTime,
}
impl FileRetention {
    /// Construct a setting; it is validated before it is sent.
    pub fn new(mode: RetentionMode, retain_until: SystemTime) -> Self {
        Self { mode, retain_until }
    }
}

/// The service-reported retention state; unreadable does not mean unprotected.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileRetentionState {
    /// The reported setting.
    Set(FileRetention),
    /// The service reported no setting.
    Unset,
    /// The caller may not read this setting.
    Unauthorized,
}
/// Options for an update. The default does not bypass governance.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct UpdateRetentionOptions {
    bypass_governance: bool,
}
impl UpdateRetentionOptions {
    /// Explicitly request governance bypass for this update. It cannot override compliance
    /// retention or a legal hold, and requires the `bypassGovernance` capability.
    pub fn with_bypass_governance(mut self, _marker: super::delete::BypassGovernance) -> Self {
        self.bypass_governance = true;
        self
    }
}
/// The identity and service-reported state after an update.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct UpdatedRetention {
    /// Updated version ID.
    pub file_id: FileId,
    /// Updated file name.
    pub file_name: String,
    /// State reported by the service; it may be unreadable after a successful update.
    pub retention: FileRetentionState,
}
fn parse_setting(value: &Value) -> Result<FileRetentionState, Error> {
    if value.is_null() {
        return Ok(FileRetentionState::Unset);
    }
    let obj = value
        .as_object()
        .ok_or_else(|| Error::serialization("invalid retention value"))?;
    let mode = obj
        .get("mode")
        .ok_or_else(|| Error::serialization("retention mode missing"))?;
    if mode.is_null() {
        return Ok(FileRetentionState::Unset);
    }
    let mode = mode
        .as_str()
        .ok_or_else(|| Error::serialization("invalid retention mode"))?;
    let millis = obj
        .get("retainUntilTimestamp")
        .and_then(Value::as_u64)
        .ok_or_else(|| Error::serialization("invalid retention timestamp"))?;
    if millis > i64::MAX as u64 {
        return Err(Error::serialization("retention timestamp overflows"));
    }
    let retain_until = UNIX_EPOCH
        .checked_add(Duration::from_millis(millis))
        .ok_or_else(|| Error::serialization("retention timestamp overflows"))?;
    Ok(FileRetentionState::Set(FileRetention::new(
        RetentionMode::from(mode.to_owned()),
        retain_until,
    )))
}
fn parse_envelope(envelope: &ReadAuthorized) -> Result<FileRetentionState, Error> {
    if !envelope.is_client_authorized_to_read {
        return Ok(FileRetentionState::Unauthorized);
    }
    parse_setting(envelope.value.as_ref().unwrap_or(&Value::Null))
}
fn parse_response(value: &Value) -> Result<FileRetentionState, Error> {
    if value.get("isClientAuthorizedToRead").is_some() {
        let envelope: ReadAuthorized = serde_json::from_value(value.clone())
            .map_err(|_| Error::serialization("invalid retention authorization envelope"))?;
        parse_envelope(&envelope)
    } else {
        parse_setting(value)
    }
}
impl FileInfo {
    /// Decode retention. `None` means B2 omitted the field; it does not imply unset.
    pub fn retention_state(&self) -> Result<Option<FileRetentionState>, Error> {
        self.file_retention.as_ref().map(parse_envelope).transpose()
    }
}
impl FileVersion {
    /// Decode retention from a listing. `None` means B2 omitted the field.
    pub fn retention_state(&self) -> Result<Option<FileRetentionState>, Error> {
        self.file_retention
            .as_deref()
            .map(parse_envelope)
            .transpose()
    }
}
impl FilesClient {
    /// Set or clear retention on exactly one version. Compliance retention cannot be shortened or
    /// removed, even with governance bypass. A successful update can report `Unauthorized` if the
    /// key cannot read the result. B2 enforces capability and existing-retention rules. B2 validates the accepted timestamp range;
    /// the SDK checks Unix-epoch and integer representability but does not impose a local duration limit.
    pub async fn update_retention(
        &self,
        id: &FileId,
        name: &str,
        retention: Option<FileRetention>,
        options: UpdateRetentionOptions,
    ) -> Result<UpdatedRetention, Error> {
        if name.is_empty() {
            return Err(Error::invalid_config("file name must not be empty"));
        }
        let value = if let Some(retention) = retention {
            if matches!(retention.mode, RetentionMode::Unknown(_)) {
                return Err(Error::invalid_config("unknown retention mode"));
            }
            let duration = retention
                .retain_until
                .duration_since(UNIX_EPOCH)
                .map_err(|_| Error::invalid_config("retention precedes Unix epoch"))?;
            let millis = i64::try_from(duration.as_millis())
                .map_err(|_| Error::invalid_config("retention timestamp overflows"))?;
            json!({"mode":retention.mode,"retainUntilTimestamp":millis})
        } else {
            json!({"mode":null,"retainUntilTimestamp":null})
        };
        let body = serde_json::to_vec(&json!({"fileId":id,"fileName":name,"fileRetention":value,"bypassGovernance":options.bypass_governance})).map_err(|_| Error::serialization("encoding retention update"))?;
        let response = self
            .client
            .send_api("b2_update_file_retention", Bytes::from(body))
            .await?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response));
        }
        let data: Value = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing retention update"))?;
        if data.get("fileId").and_then(Value::as_str) != Some(id.as_str())
            || data.get("fileName").and_then(Value::as_str) != Some(name)
        {
            return Err(Error::serialization("retention response identity mismatch"));
        }
        let value = data
            .get("fileRetention")
            .ok_or_else(|| Error::serialization("retention response missing setting"))?;
        Ok(UpdatedRetention {
            file_id: id.clone(),
            file_name: name.to_owned(),
            retention: parse_response(value)?,
        })
    }
}

#[cfg(test)]
#[path = "object_lock_retention_tests.rs"]
mod object_lock_retention_tests;
