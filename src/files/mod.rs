//! Lazy file-name and version listing.

/// Composition of large files from copied and uploaded parts.
pub mod compose;

/// Server-side file and part copies.
pub mod copy;

/// Permanent single-version deletion.
pub mod delete;

/// Streaming file downloads.
pub mod download;

mod large_upload;
/// Single-request file uploads.
pub mod upload;

/// Hide markers and safe reveal operations.
pub mod hide;

/// Per-version Object Lock retention.
pub mod retention;

/// Per-version Object Lock legal holds.
pub mod legal_hold;

/// Bounded parallel download operations.
pub mod parallel;
use crate::client::Client;
use crate::error::Error;
use crate::types::{B2TimestampMillis, BucketId, FileAction, FileId};
use bytes::Bytes;
use serde::Deserialize;

/// A stored file version as returned by listing.
pub use crate::types::file::FileVersion;

/// Metadata for a file version returned without downloading its body.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FileInfo {
    /// Standard file version metadata.
    pub version: FileVersion,
    /// Non-secret server-side encryption metadata, when reported.
    pub server_side_encryption: Option<EncryptionMetadata>,
    /// Retention setting and whether the caller may read it.
    pub file_retention: Option<crate::types::bucket::ReadAuthorized>,
    /// Legal-hold setting and whether the caller may read it.
    pub legal_hold: Option<crate::types::bucket::ReadAuthorized>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileInfoWire {
    #[serde(flatten)]
    version: FileVersion,
    server_side_encryption: Option<EncryptionMetadata>,
    file_retention: Option<crate::types::bucket::ReadAuthorized>,
    legal_hold: Option<crate::types::bucket::ReadAuthorized>,
}
impl<'de> Deserialize<'de> for FileInfo {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut value = serde_json::Value::deserialize(deserializer)?;
        // B2 specifies a null checksum for hide markers, unlike uploaded versions.
        if value.get("action").and_then(serde_json::Value::as_str) == Some("hide")
            && value.get("contentSha1") == Some(&serde_json::Value::Null)
        {
            value["contentSha1"] = "none".into();
        }
        let mut wire: FileInfoWire = serde_json::from_value(value)
            .map_err(|_| serde::de::Error::custom("invalid file metadata"))?;
        wire.version.server_side_encryption = wire
            .server_side_encryption
            .as_ref()
            .map(|metadata| Box::new(metadata.encryption.clone()));
        wire.version.file_retention = wire.file_retention.clone().map(Box::new);
        wire.version.legal_hold = wire.legal_hold.clone().map(Box::new);
        Ok(Self {
            version: wire.version,
            server_side_encryption: wire.server_side_encryption,
            file_retention: wire.file_retention,
            legal_hold: wire.legal_hold,
        })
    }
}

impl FileInfo {
    /// Whole-file SHA-1 carried in file info for a large file, when reported.
    pub fn large_file_sha1(&self) -> Option<&str> {
        self.version
            .file_info
            .get("large_file_sha1")
            .map(String::as_str)
    }
}

/// Server-reported encryption details; customer keys are never retained.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EncryptionMetadata {
    /// The typed encryption mode and algorithm.
    pub encryption: crate::types::Encryption,
    /// Original wire mode; migrate to `encryption`.
    #[deprecated(note = "use the typed encryption field")]
    pub mode: Option<String>,
    /// Original wire algorithm; migrate to `encryption`.
    #[deprecated(note = "use the typed encryption field")]
    pub algorithm: Option<String>,
    /// Key fingerprint retained privately for future resume checks, and redacted in diagnostics.
    #[allow(dead_code)]
    pub(crate) customer_key_md5: Option<crate::Secret<String>>,
}

#[allow(deprecated)]
impl<'de> Deserialize<'de> for EncryptionMetadata {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            mode: Option<String>,
            algorithm: Option<String>,
            #[serde(default, deserialize_with = "deserialize_key_fingerprint")]
            customer_key_md5: Option<crate::Secret<String>>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let encryption = serde_json::from_value(serde_json::json!({
            "mode": wire.mode, "algorithm": wire.algorithm
        }))
        .map_err(serde::de::Error::custom)?;
        Ok(Self {
            encryption,
            mode: wire.mode,
            algorithm: wire.algorithm,
            customer_key_md5: wire.customer_key_md5,
        })
    }
}

fn deserialize_key_fingerprint<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<crate::Secret<String>>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.map(crate::Secret::new))
}

#[cfg(test)]
mod encryption_metadata_tests {
    use super::EncryptionMetadata;

    #[test]
    fn fingerprint_is_retained_privately_and_redacted() {
        let metadata: EncryptionMetadata = serde_json::from_str(
            r#"{"mode":"SSE-C","algorithm":"AES256","customerKeyMd5":"md5-value"}"#,
        )
        .unwrap();
        assert_eq!(
            metadata.customer_key_md5.as_ref().unwrap().expose(),
            "md5-value"
        );
        assert!(!format!("{metadata:?}").contains("md5-value"));
    }
}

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
#[derive(Clone)]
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

impl std::fmt::Debug for FileEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File(value) => f.debug_tuple("File").field(value).finish(),
            Self::HideMarker(value) => f.debug_tuple("HideMarker").field(value).finish(),
            Self::Started(value) => f.debug_tuple("Started").field(value).finish(),
            Self::Folder(value) => f.debug_tuple("Folder").field(value).finish(),
            Self::Unknown(_) => f.debug_tuple("Unknown").field(&"[REDACTED]").finish(),
        }
    }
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
    /// Read metadata by version ID without transferring file contents.
    pub async fn info_by_id(&self, id: &FileId) -> Result<FileInfo, Error> {
        let body = serde_json::to_vec(&serde_json::json!({"fileId": id}))
            .map_err(|_| Error::serialization("encoding file info request"))?;
        let response = self
            .client
            .send_api("b2_get_file_info", Bytes::from(body))
            .await?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response));
        }
        serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing file metadata"))
    }

    /// Read metadata for the exact current visible name without transferring file contents.
    pub async fn info_by_name(&self, bucket: &BucketId, name: &str) -> Result<FileInfo, Error> {
        let not_found = || Error::api_status(404, "file not found").with_code("not_found");
        if name.is_empty() {
            return Err(not_found());
        }
        let body = serde_json::to_vec(&serde_json::json!({"bucketId": bucket, "maxFileCount": 1, "startFileName": name, "prefix": name}))
            .map_err(|_| Error::serialization("encoding file info request"))?;
        let response = self
            .client
            .send_api("b2_list_file_names", Bytes::from(body))
            .await?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response));
        }
        #[derive(Deserialize)]
        struct InfoPage {
            files: Vec<serde_json::Value>,
        }
        let page: InfoPage = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing file metadata listing"))?;
        let entry = page.files.into_iter().next().ok_or_else(not_found)?;
        if entry.get("fileName").and_then(serde_json::Value::as_str) != Some(name)
            || matches!(
                entry.get("action").and_then(serde_json::Value::as_str),
                Some("hide" | "folder" | "start")
            )
        {
            return Err(not_found());
        }
        serde_json::from_value(entry).map_err(|_| Error::serialization("parsing file metadata"))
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
    /// List file versions and hide markers. Use `b2_list_unfinished_large_files` to enumerate unfinished uploads.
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
        self.list_with_parser(bucket, options, versions, parse_entry)
    }

    pub(crate) fn list_names_for_sync(
        &self,
        bucket: &BucketId,
        options: ListOptions,
    ) -> Result<
        impl futures_util::Stream<Item = Result<SyncListedEntry, Error>> + Send + 'static,
        Error,
    > {
        self.list_with_parser(bucket, options, false, parse_sync_entry)
    }

    fn list_with_parser<T, F>(
        &self,
        bucket: &BucketId,
        options: ListOptions,
        versions: bool,
        parser: F,
    ) -> Result<impl futures_util::Stream<Item = Result<T, Error>> + Send + 'static, Error>
    where
        T: Send + 'static,
        F: Fn(serde_json::Value) -> Result<T, Error> + Copy + Send + 'static,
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
            seen: Default::default(),
        };
        Ok(crate::listing::paginate(
            state,
            move |mut state| async move {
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
                crate::listing::check_cursor(
                    &mut state.seen,
                    next_name
                        .as_ref()
                        .map(|name| (name.clone(), next_id.clone())),
                    "file listing cursor did not advance",
                )?;
                let done = next_name.is_none();
                state.cursor_name = next_name;
                state.cursor_id = next_id;
                let entries = page
                    .files
                    .into_iter()
                    .map(parser)
                    .collect::<Result<_, _>>()?;
                Ok((state, entries, done))
            },
        ))
    }
}
pub(crate) enum SyncListedEntry {
    File(Box<FileVersion>),
    Unreadable { name: String, error: Error },
}

fn parse_sync_entry(value: serde_json::Value) -> Result<SyncListedEntry, Error> {
    let name = value
        .get("fileName")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| Error::serialization("file listing entry lacks file name"))?
        .to_owned();
    match parse_entry(value) {
        Ok(FileEntry::File(file)) => Ok(SyncListedEntry::File(Box::new(file))),
        Ok(_) => Ok(SyncListedEntry::Unreadable {
            name,
            error: Error::serialization("unexpected entry in sync destination listing"),
        }),
        Err(error) => Ok(SyncListedEntry::Unreadable { name, error }),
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
    seen: std::collections::HashSet<(String, Option<String>)>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    files: Vec<serde_json::Value>,
    next_file_name: Option<String>,
    next_file_id: Option<String>,
}

#[cfg(test)]
mod listing_entry_tests {
    use super::{SyncListedEntry, parse_entry, parse_sync_entry};
    use serde_json::json;

    #[test]
    fn malformed_listing_entries_are_classified_by_their_wire_action() {
        for (entry, message) in [
            (
                json!({"fileName":"file"}),
                "file listing entry lacks action",
            ),
            (json!({"action":"folder"}), "folder lacks file name"),
            (
                json!({"action":"hide","fileName":"file"}),
                "parsing hide marker",
            ),
            (
                json!({"action":"start","fileName":"file"}),
                "parsing started file",
            ),
        ] {
            let error = parse_entry(entry).unwrap_err();
            assert_eq!(error.kind(), crate::ErrorKind::Serialization);
            assert!(error.to_string().contains(message), "{error}");
        }
    }

    #[test]
    fn sync_listing_requires_an_identity_and_rejects_prefix_entries_as_files() {
        let error = parse_sync_entry(json!({"action":"upload"}))
            .err()
            .expect("name is required");
        assert_eq!(error.kind(), crate::ErrorKind::Serialization);
        assert!(
            error
                .to_string()
                .contains("file listing entry lacks file name")
        );
        let entry = parse_sync_entry(json!({"action":"folder","fileName":"folder/"})).unwrap();
        let SyncListedEntry::Unreadable { name, error } = entry else {
            panic!("folder is not a sync file")
        };
        assert_eq!(name, "folder/");
        assert_eq!(error.kind(), crate::ErrorKind::Serialization);
        assert!(
            error
                .to_string()
                .contains("unexpected entry in sync destination listing")
        );
    }
}

#[cfg(test)]
mod simulator_client_tests {
    use crate::files::download::{DownloadOptions, Verification};
    use crate::files::{FileEntry, ListOptions};
    use crate::transport::{HttpTransport, Simulator};
    use crate::types::{BucketId, BucketName};
    use crate::{Client, ClientOptions};
    use bytes::Bytes;
    use futures_util::StreamExt;
    use http::Request;
    use std::sync::Arc;

    async fn seeded_client() -> (Client, BucketId, BucketName) {
        let simulator = Simulator::new();
        let id = simulator.seed("simulator-client-test");
        let name = BucketName::new("simulator-client-test").unwrap();
        let client = Client::new(
            "test-key",
            "test-secret",
            ClientOptions::new()
                .transport(Arc::new(simulator.clone()))
                .api_base("http://b2sim.invalid")
                .danger_accept_any_host(),
        )
        .await
        .unwrap();
        let response = client
            .send_api(
                "b2_get_upload_url",
                Bytes::from(serde_json::json!({"bucketId": id}).to_string()),
            )
            .await
            .unwrap();
        assert!(response.status().is_success());
        let data: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
        for _ in 0..2 {
            let request = Request::post(data["uploadUrl"].as_str().unwrap())
                .header(
                    "authorization",
                    data["authorizationToken"].as_str().unwrap(),
                )
                .header("x-bz-file-name", "dir%2Ffile.txt")
                .header(
                    "x-bz-content-sha1",
                    "a9993e364706816aba3e25717850c26c9cd0d89d",
                )
                .header("content-type", "text/plain")
                .body(Bytes::from_static(b"abc"))
                .unwrap();
            assert!(
                simulator
                    .execute(request)
                    .await
                    .unwrap()
                    .status()
                    .is_success()
            );
        }
        (client, id, name)
    }

    #[tokio::test]
    async fn simulator_client_file_listing() {
        let (client, bucket, _) = seeded_client().await;
        let rows: Vec<_> = client
            .files()
            .list_names(&bucket, ListOptions::default())
            .unwrap()
            .collect()
            .await;
        assert_eq!(rows.len(), 1);
        match rows.into_iter().next().unwrap().unwrap() {
            FileEntry::File(file) => assert_eq!(file.file_name, "dir/file.txt"),
            _ => panic!("expected a file"),
        }
    }

    #[tokio::test]
    async fn simulator_client_file_metadata() {
        let (client, bucket, _) = seeded_client().await;
        let info = client
            .files()
            .info_by_name(&bucket, "dir/file.txt")
            .await
            .unwrap();
        assert_eq!(info.version.file_name, "dir/file.txt");
        assert_eq!(info.version.content_length, 3);
        assert_eq!(info.version.content_type, "text/plain");
        assert!(
            client
                .files()
                .info_by_name(&bucket, "dir/file")
                .await
                .unwrap_err()
                .is_not_found()
        );
    }

    #[tokio::test]
    async fn simulator_client_file_download() {
        let (client, _, bucket) = seeded_client().await;
        let mut reader = client
            .files()
            .download_content(&bucket, "dir/file.txt", DownloadOptions::default())
            .await
            .unwrap();
        let mut result = Vec::new();
        while let Some(chunk) = reader.next().await {
            result.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(result, b"abc");
        assert_eq!(reader.verification(), Verification::Verified);
        let mut ranged = client
            .files()
            .download_content(
                &bucket,
                "dir/file.txt",
                DownloadOptions::default().range(1, 10),
            )
            .await
            .unwrap();
        let mut partial = Vec::new();
        while let Some(chunk) = ranged.next().await {
            partial.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(partial, b"bc");
        assert_eq!(ranged.verification(), Verification::Unavailable);
    }
}

#[cfg(test)]
#[path = "files_list_tests.rs"]
mod files_list_tests;

#[cfg(test)]
#[path = "files_metadata_tests.rs"]
mod files_metadata_tests;
