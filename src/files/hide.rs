//! Hide and reveal file names using versioned hide markers.
//!
//! Hiding creates a new marker; it does not delete older data or stop storage charges. Each hide
//! creates another marker. Revealing is a non-atomic read followed by deletion of only the marker's
//! exact version ID; concurrent writers can change which version is newest.
use crate::error::Error;
use crate::files::FilesClient;
use crate::types::{B2TimestampMillis, BucketId, FileAction, FileId};
use bytes::Bytes;
use serde::Deserialize;

/// Metadata for a newly created hide marker.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct HideMarker {
    /// Marker version ID.
    pub file_id: FileId,
    /// Returned file name, or the requested name if omitted by the service.
    pub file_name: String,
    /// The `hide` action.
    pub action: FileAction,
    /// Creation time in milliseconds.
    pub upload_timestamp: B2TimestampMillis,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HideResponse {
    file_id: FileId,
    file_name: Option<String>,
    action: FileAction,
    upload_timestamp: B2TimestampMillis,
}
impl FilesClient {
    /// Create a new hide marker for this name without deleting any previous version.
    pub async fn hide(&self, bucket: &BucketId, name: &str) -> Result<HideMarker, Error> {
        let body = serde_json::to_vec(&serde_json::json!({"bucketId":bucket,"fileName":name}))
            .map_err(|_| Error::serialization("encoding hide request"))?;
        let response = self
            .client
            .send_api("b2_hide_file", Bytes::from(body))
            .await?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response));
        }
        let marker: HideResponse = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing hide response"))?;
        if marker.action != FileAction::Hide {
            return Err(Error::serialization("unexpected hide response action"));
        }
        Ok(HideMarker {
            file_id: marker.file_id,
            file_name: marker.file_name.unwrap_or_else(|| name.to_owned()),
            action: marker.action,
            upload_timestamp: marker.upload_timestamp,
        })
    }
}

/// Result of revealing one name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Revealed {
    /// The newest marker was removed or had already disappeared.
    Removed,
    /// The newest version is not a hide marker, so nothing was deleted.
    NotHidden,
}
impl FilesClient {
    /// Remove only the newest hide marker for the exact name. A visible upload is left untouched;
    /// an absent name returns a not-found error. This read–delete sequence is not atomic.
    pub async fn reveal(&self, bucket: &BucketId, name: &str) -> Result<Revealed, Error> {
        let body = serde_json::to_vec(&serde_json::json!({"bucketId":bucket,"prefix":name,"startFileName":name,"maxFileCount":1})).map_err(|_| Error::serialization("encoding reveal listing"))?;
        let response = self
            .client
            .send_api("b2_list_file_versions", Bytes::from(body))
            .await?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response));
        }
        let page: super::Page = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing reveal listing"))?;
        let not_found = || Error::api_status(404, "file not found").with_code("not_found");
        let entry = page.files.into_iter().next().ok_or_else(not_found)?;
        if entry.get("fileName").and_then(serde_json::Value::as_str) != Some(name) {
            return Err(not_found());
        }
        let marker = match super::parse_entry(entry)? {
            super::FileEntry::HideMarker(marker) => marker,
            super::FileEntry::File(_) | super::FileEntry::Started(_) => {
                return Ok(Revealed::NotHidden);
            }
            super::FileEntry::Folder(_) | super::FileEntry::Unknown(_) => {
                return Err(Error::serialization(
                    "cannot determine newest version action",
                ));
            }
        };
        let body = serde_json::to_vec(
            &serde_json::json!({"fileName":marker.file_name,"fileId":marker.file_id}),
        )
        .map_err(|_| Error::serialization("encoding reveal deletion"))?;
        let response = self
            .client
            .send_api("b2_delete_file_version", Bytes::from(body))
            .await?;
        if response.status().is_success() {
            return Ok(Revealed::Removed);
        }
        let error = Error::from_api_response(&response);
        if error.is_not_found()
            || (error.status() == Some(400) && error.b2_code() == Some("file_not_present"))
        {
            return Ok(Revealed::Removed);
        }
        Err(error)
    }
}
