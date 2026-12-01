//! Lazy file-name and version listing.
use crate::client::Client;
use crate::error::Error;
use crate::types::{B2TimestampMillis, BucketId, FileAction, FileId};
use bytes::Bytes;
use serde::Deserialize;

/// A stored file version as returned by listing.
pub use crate::types::file::FileVersion;

/// Listing options, with omitted filters sent as absent fields.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ListOptions {
    prefix: Option<String>,
    delimiter: Option<String>,
    page_size: Option<u32>,
}
impl ListOptions {
    /// Restrict names to this prefix.
    pub fn prefix(mut self, value: impl Into<String>) -> Self {
        self.prefix = Some(value.into());
        self
    }
    /// Group names into virtual folders using this delimiter.
    pub fn delimiter(mut self, value: impl Into<String>) -> Self {
        self.delimiter = Some(value.into());
        self
    }
    /// Request a maximum number of entries per page; zero is invalid and values above 10,000 are clamped.
    pub fn page_size(mut self, value: u32) -> Self {
        self.page_size = Some(value);
        self
    }
}

/// An entry representing a file version or an unfinished upload.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct VersionMarker {
    /// Version ID.
    pub file_id: FileId,
    /// File name.
    pub file_name: String,
    /// Timestamp when available.
    #[serde(default)]
    pub upload_timestamp: Option<B2TimestampMillis>,
}

/// A listing entry. Folders are virtual and have no file ID.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum FileEntry {
    /// Uploaded or copied file.
    File(FileVersion),
    /// A hide marker.
    HideMarker(VersionMarker),
    /// An unfinished large file.
    Started(VersionMarker),
    /// A virtual delimiter-grouped folder name.
    Folder(String),
    /// An action unknown to this SDK; the original fields are preserved.
    Unknown(serde_json::Value),
}

/// File operations over a shared client session.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FilesClient {
    client: Client,
}
impl FilesClient {
    pub(crate) fn new(client: Client) -> Self {
        Self { client }
    }
    /// List current visible names. Names whose newest version is hidden are omitted by B2.
    pub fn list_names(
        &self,
        bucket: &BucketId,
        options: ListOptions,
    ) -> Result<impl futures_util::Stream<Item = Result<FileEntry, Error>> + Send + 'static, Error>
    {
        self.list(bucket, options, false)
    }
    /// List all file versions, including hidden and unfinished versions.
    pub fn list_versions(
        &self,
        bucket: &BucketId,
        options: ListOptions,
    ) -> Result<impl futures_util::Stream<Item = Result<FileEntry, Error>> + Send + 'static, Error>
    {
        self.list(bucket, options, true)
    }
    fn list(
        &self,
        bucket: &BucketId,
        options: ListOptions,
        versions: bool,
    ) -> Result<impl futures_util::Stream<Item = Result<FileEntry, Error>> + Send + 'static, Error>
    {
        let size = options.page_size.unwrap_or(1000);
        if size == 0 {
            return Err(Error::invalid_config("file page size must be positive"));
        }
        let state = State {
            client: self.client.clone(),
            bucket: bucket.clone(),
            options,
            size: size.min(10_000),
            versions,
            cursor_name: None,
            cursor_id: None,
        };
        Ok(crate::listing::paginate(state, |mut state| async move {
            let mut body =
                serde_json::json!({"bucketId": state.bucket, "maxFileCount": state.size});
            if let Some(prefix) = &state.options.prefix {
                body["prefix"] = prefix.as_str().into();
            }
            if let Some(delimiter) = &state.options.delimiter {
                body["delimiter"] = delimiter.as_str().into();
            }
            if let Some(name) = &state.cursor_name {
                body["startFileName"] = name.as_str().into();
            }
            if let Some(id) = &state.cursor_id {
                body["startFileId"] = id.as_str().into();
            }
            let encoded = serde_json::to_vec(&body)
                .map_err(|_| Error::serialization("encoding file listing request"))?;
            let endpoint = if state.versions {
                "b2_list_file_versions"
            } else {
                "b2_list_file_names"
            };
            let response = state
                .client
                .send_api(endpoint, Bytes::from(encoded))
                .await?;
            if !response.status().is_success() {
                return Err(Error::from_api_response(&response));
            }
            let page: Page = serde_json::from_slice(response.body())
                .map_err(|_| Error::serialization("parsing file listing response"))?;
            let next_name = page.next_file_name.filter(|s| !s.is_empty());
            let next_id = if state.versions {
                page.next_file_id.filter(|s| !s.is_empty())
            } else {
                None
            };
            if page.files.is_empty()
                && next_name.is_some()
                && next_name == state.cursor_name
                && next_id == state.cursor_id
            {
                return Err(Error::serialization("file listing cursor did not advance"));
            }
            let done = next_name.is_none();
            state.cursor_name = next_name;
            state.cursor_id = next_id;
            let entries = page
                .files
                .into_iter()
                .map(parse_entry)
                .collect::<Result<_, _>>()?;
            Ok((state, entries, done))
        }))
    }
}
fn parse_entry(value: serde_json::Value) -> Result<FileEntry, Error> {
    let action = value
        .get("action")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| Error::serialization("file listing entry lacks action"))?;
    match FileAction::from(action.to_owned()) {
        FileAction::Upload | FileAction::Copy => serde_json::from_value(value)
            .map(FileEntry::File)
            .map_err(|_| Error::serialization("parsing file entry")),
        FileAction::Hide => serde_json::from_value(value)
            .map(FileEntry::HideMarker)
            .map_err(|_| Error::serialization("parsing hide marker")),
        FileAction::Start => serde_json::from_value(value)
            .map(FileEntry::Started)
            .map_err(|_| Error::serialization("parsing started file")),
        FileAction::Folder => value
            .get("fileName")
            .and_then(serde_json::Value::as_str)
            .map(|name| FileEntry::Folder(name.to_owned()))
            .ok_or_else(|| Error::serialization("folder lacks file name")),
        FileAction::Unknown(_) => Ok(FileEntry::Unknown(value)),
    }
}
struct State {
    client: Client,
    bucket: BucketId,
    options: ListOptions,
    size: u32,
    versions: bool,
    cursor_name: Option<String>,
    cursor_id: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    files: Vec<serde_json::Value>,
    next_file_name: Option<String>,
    next_file_id: Option<String>,
}
