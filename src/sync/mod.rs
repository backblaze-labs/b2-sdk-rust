//! One-way synchronization of local files to B2.

/// Comparison used to decide whether a local file differs from its remote counterpart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Comparator {
    /// Compare source modification times at millisecond resolution.
    #[default]
    ModTime,
    /// Compare file lengths.
    Size,
    /// Compare the whole-file SHA-1.
    Sha1,
    /// Skip every remote name that already exists.
    None,
}

/// A cloneable handle for cooperatively stopping a sync and receiving partial results.
#[derive(Debug, Clone)]
pub struct SyncCancellation {
    state: tokio::sync::watch::Sender<bool>,
}

impl SyncCancellation {
    /// Create a cancellation handle that has not been cancelled.
    pub fn new() -> Self {
        let (state, _) = tokio::sync::watch::channel(false);
        Self { state }
    }

    /// Request cancellation. This is idempotent and wakes current and future waiters.
    pub fn cancel(&self) {
        self.state.send_replace(true);
    }

    /// Whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        *self.state.borrow()
    }

    async fn cancelled(&self) {
        let mut receiver = self.state.subscribe();
        loop {
            if *receiver.borrow_and_update() {
                return;
            }
            if receiver.changed().await.is_err() {
                return;
            }
        }
    }
}

impl Default for SyncCancellation {
    fn default() -> Self {
        Self::new()
    }
}

/// Options for a one-way sync.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct SyncOptions {
    comparator: Option<Comparator>,
    concurrency: Option<usize>,
    conflicting_comparator: bool,
    conflicting_concurrency: bool,
    dry_run: bool,
    cancellation: Option<SyncCancellation>,
}

impl SyncOptions {
    /// Set the comparison mode. Setting different modes is invalid.
    pub fn compare(mut self, mode: Comparator) -> Self {
        self.conflicting_comparator |= self.comparator.is_some_and(|old| old != mode);
        self.comparator = Some(mode);
        self
    }

    /// Set the maximum number of simultaneous file uploads; the default is four.
    pub fn concurrency(mut self, limit: usize) -> Self {
        self.conflicting_concurrency |= self.concurrency.is_some_and(|old| old != limit);
        self.concurrency = Some(limit);
        self
    }

    /// Set the cooperative cancellation handle.
    pub fn cancellation(mut self, handle: SyncCancellation) -> Self {
        self.cancellation = Some(handle);
        self
    }

    /// Report the planned changes without writing to B2.
    pub fn dry_run(mut self, enabled: bool) -> Self {
        self.dry_run = enabled;
        self
    }

    fn validate(&self) -> Result<(Comparator, usize), crate::Error> {
        if self.conflicting_comparator {
            return Err(crate::Error::invalid_config("conflicting comparison modes"));
        }
        if self.conflicting_concurrency {
            return Err(crate::Error::invalid_config(
                "conflicting concurrency settings",
            ));
        }
        let limit = self.concurrency.unwrap_or(4);
        if limit == 0 {
            return Err(crate::Error::invalid_config("concurrency must be positive"));
        }
        Ok((self.comparator.unwrap_or_default(), limit))
    }
}

fn remote_name(prefix: &str, relative: &std::path::Path) -> Result<String, crate::Error> {
    let mut name = prefix.to_owned();
    if !name.is_empty() && !name.ends_with('/') {
        name.push('/');
    }
    let mut first = true;
    for component in relative.components() {
        let std::path::Component::Normal(value) = component else {
            return Err(crate::Error::invalid_config("invalid relative sync path"));
        };
        let value = value
            .to_str()
            .ok_or_else(|| crate::Error::invalid_config("sync path is not UTF-8"))?;
        if !first {
            name.push('/');
        }
        first = false;
        name.push_str(value);
    }
    if first {
        return Err(crate::Error::invalid_config("empty relative sync path"));
    }
    crate::codec::encode_file_name(&name)
        .map_err(|_| crate::Error::invalid_config("invalid remote sync name"))?;
    Ok(name)
}

fn remote_matches(
    mode: Comparator,
    size: u64,
    modified_millis: i64,
    digest: Option<crate::types::Sha1Digest>,
    remote: &crate::types::file::FileVersion,
) -> Result<bool, crate::Error> {
    use crate::types::{ContentSha1, Sha1Digest};
    match mode {
        Comparator::None => Ok(true),
        Comparator::Size => Ok(size == remote.content_length),
        Comparator::ModTime => match remote.file_info.get("src_last_modified_millis") {
            None => Ok(false),
            Some(value) => value
                .parse::<i64>()
                .map(|value| value == modified_millis)
                .map_err(|_| {
                    crate::Error::serialization("invalid remote source modification time")
                }),
        },
        Comparator::Sha1 => {
            let local =
                digest.ok_or_else(|| crate::Error::invalid_config("sync SHA-1 is missing"))?;
            let remote_digest = match remote.content_sha1 {
                ContentSha1::Digest(value) | ContentSha1::Unverified(value) => Some(value),
                _ => match remote.file_info.get("large_file_sha1") {
                    None => None,
                    Some(value) if value == "none" => None,
                    Some(value) => Some(Sha1Digest::from_hex(value).map_err(|_| {
                        crate::Error::serialization("invalid remote large file checksum")
                    })?),
                },
            };
            Ok(remote_digest == Some(local))
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn safe_open_anchored(
    root: &cap_std::fs::Dir,
    relative: &std::path::Path,
) -> std::io::Result<std::fs::File> {
    use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt, OpenOptionsSyncExt};
    use cap_std::fs::OpenOptions;
    use std::path::Component;

    let mut dir = root.try_clone()?;
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid relative sync path",
            ));
        };
        if components.peek().is_some() {
            dir = dir.open_dir_nofollow(name)?;
        } else {
            let mut options = OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No).nonblock(true);
            let file = dir.open_with(name, &options)?.into_std();
            if !file.metadata()?.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "sync source is not a regular file",
                ));
            }
            return Ok(file);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "empty relative sync path",
    ))
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileSnapshot {
    device: u64,
    inode: u64,
    size: u64,
    modified: std::time::SystemTime,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn snapshot_file(file: &std::fs::File) -> std::io::Result<FileSnapshot> {
    use cap_fs_ext::MetadataExt;
    let cap_file = cap_std::fs::File::from_std(file.try_clone()?);
    let identity = cap_file.metadata()?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "sync source is not a regular file",
        ));
    }
    Ok(FileSnapshot {
        device: identity.dev(),
        inode: identity.ino(),
        size: metadata.len(),
        modified: metadata.modified()?,
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
impl FileSnapshot {
    fn matches(&self, file: &std::fs::File) -> std::io::Result<bool> {
        Ok(*self == snapshot_file(file)?)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
struct WalkItem {
    relative: std::path::PathBuf,
    snapshot: std::io::Result<FileSnapshot>,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn walk_files(root: &cap_std::fs::Dir) -> std::io::Result<Vec<WalkItem>> {
    use cap_fs_ext::DirExt;
    let mut pending = vec![(root.try_clone()?, std::path::PathBuf::new())];
    let mut found = Vec::new();
    while let Some((dir, parent)) = pending.pop() {
        let entries = match dir.entries() {
            Ok(entries) => entries,
            Err(error) if !parent.as_os_str().is_empty() => {
                found.push(WalkItem {
                    relative: parent,
                    snapshot: Err(error),
                });
                continue;
            }
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let relative = parent.join(&name);
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) => {
                    found.push(WalkItem {
                        relative,
                        snapshot: Err(error),
                    });
                    continue;
                }
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                match dir.open_dir_nofollow(&name) {
                    Ok(child) => pending.push((child, relative)),
                    Err(error) => found.push(WalkItem {
                        relative,
                        snapshot: Err(error),
                    }),
                }
            } else if kind.is_file() {
                let snapshot = safe_open_anchored(&dir, std::path::Path::new(&name))
                    .and_then(|file| snapshot_file(&file));
                found.push(WalkItem { relative, snapshot });
            }
        }
    }
    found.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(found)
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn hash_opened(
    root: &cap_std::fs::Dir,
    relative: &std::path::Path,
    snapshot: &FileSnapshot,
) -> std::io::Result<crate::types::Sha1Digest> {
    use sha1::{Digest, Sha1};
    use std::io::Read;
    let mut file = safe_open_anchored(root, relative)?;
    if !snapshot.matches(&file)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "sync source changed after walk",
        ));
    }
    let mut hasher = Sha1::new();
    let mut total = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total = total.checked_add(n as u64).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "sync source length overflow",
            )
        })?;
        if total > snapshot.size {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "sync source grew",
            ));
        }
        hasher.update(&buffer[..n]);
    }
    if total != snapshot.size || !snapshot.matches(&file)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "sync source changed while hashing",
        ));
    }
    Ok(crate::types::Sha1Digest(hasher.finalize().into()))
}

/// An individual local path that could not be synchronized.
#[derive(Debug)]
#[non_exhaustive]
pub struct SyncFileFailure {
    path: std::path::PathBuf,
    error: crate::Error,
}
impl SyncFileFailure {
    /// Local path relative to the sync root.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
    /// Error that prevented this path from being uploaded.
    pub fn error(&self) -> &crate::Error {
        &self.error
    }
}

/// Completed and failed work from a sync, sorted by relative path.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct SyncResult {
    uploaded: Vec<String>,
    skipped: Vec<String>,
    failed: Vec<SyncFileFailure>,
    bytes_uploaded: u64,
}
impl SyncResult {
    /// Files uploaded, or planned for upload in a dry run.
    pub fn uploaded(&self) -> &[String] {
        &self.uploaded
    }
    /// Files already matching the selected comparison.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }
    /// Files that could not be synchronized.
    pub fn failed(&self) -> &[SyncFileFailure] {
        &self.failed
    }
    /// Bytes uploaded successfully, or zero in a dry run.
    pub fn bytes_uploaded(&self) -> u64 {
        self.bytes_uploaded
    }
    fn sort(&mut self) {
        self.uploaded.sort();
        self.skipped.sort();
        self.failed.sort_by(|a, b| a.path.cmp(&b.path));
    }
}

/// A sync error with its partial result and underlying SDK error.
#[derive(Debug)]
#[non_exhaustive]
pub struct SyncError {
    error: crate::Error,
    result: SyncResult,
}
impl SyncError {
    fn new(error: crate::Error, mut result: SyncResult) -> Self {
        result.sort();
        Self { error, result }
    }
    /// The classification of the underlying SDK error.
    pub fn kind(&self) -> crate::ErrorKind {
        self.error.kind()
    }
    /// Successfully completed, skipped, and failed paths before the error.
    pub fn result(&self) -> &SyncResult {
        &self.result
    }
    /// Underlying SDK error.
    pub fn error(&self) -> &crate::Error {
        &self.error
    }
    /// Consume the error and retrieve the partial result.
    pub fn into_result(self) -> SyncResult {
        self.result
    }
}
impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for SyncError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

fn io_error(message: &'static str, error: std::io::Error) -> crate::Error {
    crate::Error::stream_io(message).with_source(Box::new(error))
}

fn platform_guard() -> Result<(), crate::Error> {
    if cfg!(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows"
    )) {
        Ok(())
    } else {
        Err(crate::Error::new(
            crate::ErrorKind::Unsupported,
            format!(
                "sync is unsupported on {}/{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        ))
    }
}

/// Synchronize a local directory to a bucket prefix without deleting remote objects.
///
/// A differing local file replaces the current remote version even if the remote version is newer.
/// A dry run reports planned uploads without sending writes. Callers should retain a clone of a
/// [`SyncCancellation`] handle and call `cancel` to receive partial results on cancellation.
/// Cancellation waits for an in-flight multipart start and bounded cleanup. If a start response is
/// lost or cleanup fails, the cancellation error reports that the remote outcome may be unknown.
/// Dropping this future cannot return partial results; cleanup of started multipart uploads is
/// best effort and requires the runtime to remain alive. Windows execution requires a Windows host.
///
/// ```no_run
/// # async fn example(client: &b2_sdk::Client, bucket: &b2_sdk::types::BucketId) -> Result<(), b2_sdk::SyncError> {
/// use b2_sdk::{sync, Comparator, SyncCancellation, SyncOptions};
/// let cancellation = SyncCancellation::new();
/// let options = SyncOptions::default().compare(Comparator::Sha1).dry_run(true)
///     .concurrency(1).cancellation(cancellation.clone());
/// let result = sync(client, bucket, "backup", std::path::Path::new("/local/data"), options).await?;
/// println!("{} planned uploads", result.uploaded().len());
/// # Ok(())
/// # }
/// ```
pub async fn sync(
    client: &crate::Client,
    bucket: &crate::types::BucketId,
    prefix: &str,
    root: &std::path::Path,
    options: SyncOptions,
) -> Result<SyncResult, SyncError> {
    let (comparator, concurrency) = options
        .validate()
        .map_err(|error| SyncError::new(error, SyncResult::default()))?;
    platform_guard().map_err(|error| SyncError::new(error, SyncResult::default()))?;
    sync_platform(
        client,
        bucket,
        prefix,
        root,
        options,
        comparator,
        concurrency,
    )
    .await
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
async fn sync_platform(
    _client: &crate::Client,
    _bucket: &crate::types::BucketId,
    _prefix: &str,
    _root: &std::path::Path,
    _options: SyncOptions,
    _comparator: Comparator,
    _concurrency: usize,
) -> Result<SyncResult, SyncError> {
    Err(SyncError::new(
        crate::Error::new(
            crate::ErrorKind::Unsupported,
            format!(
                "sync is unsupported on {}/{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        ),
        SyncResult::default(),
    ))
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[derive(Debug)]
struct SyncBody {
    root: std::sync::Arc<cap_std::fs::Dir>,
    relative: std::path::PathBuf,
    snapshot: FileSnapshot,
    digest: crate::types::Sha1Digest,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
impl crate::files::upload::UploadBody for SyncBody {
    fn len(&self) -> Option<u64> {
        Some(self.snapshot.size)
    }
    fn replayable(&self) -> bool {
        true
    }
    fn checksum(&self) -> Option<crate::types::Sha1Digest> {
        Some(self.digest)
    }
    fn open(
        &self,
    ) -> crate::transport::BoxFuture<'_, Result<crate::transport::RequestBody, std::io::Error>>
    {
        use sha1::{Digest, Sha1};
        use tokio::io::AsyncReadExt;
        let root = self.root.clone();
        let relative = self.relative.clone();
        let snapshot = self.snapshot.clone();
        let digest = self.digest;
        Box::pin(async move {
            let expected = snapshot.clone();
            let open_root = root.clone();
            let open_relative = relative.clone();
            let file = tokio::task::spawn_blocking(move || {
                let file = safe_open_anchored(&open_root, &open_relative)?;
                if !expected.matches(&file)? {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "sync source changed after walk",
                    ));
                }
                Ok(file)
            })
            .await
            .map_err(std::io::Error::other)??;
            let file = tokio::fs::File::from_std(file);
            let state = (Some(file), Sha1::new(), 0_u64, snapshot, digest);
            let stream = futures_util::stream::unfold(
                state,
                move |(file, mut hash, mut total, snapshot, digest)| {
                    let root = root.clone();
                    let relative = relative.clone();
                    async move {
                        let mut file = file?;
                        let mut buffer = vec![0_u8; 64 * 1024];
                        match file.read(&mut buffer).await {
                            Err(error) => Some((Err(error), (None, hash, total, snapshot, digest))),
                            Ok(0) => {
                                let std_file = file.into_std().await;
                                let expected = snapshot.clone();
                                let path_same = tokio::task::spawn_blocking(move || {
                                    safe_open_anchored(&root, &relative)
                                        .and_then(|current| expected.matches(&current))
                                })
                                .await
                                .map_err(std::io::Error::other)
                                .and_then(|value| value);
                                let same = snapshot
                                    .matches(&std_file)
                                    .and_then(|opened| path_same.map(|path| opened && path));
                                let actual =
                                    crate::types::Sha1Digest(hash.clone().finalize().into());
                                match same {
                                    Ok(true) if total == snapshot.size && actual == digest => None,
                                    Ok(_) => Some((
                                        Err(std::io::Error::new(
                                            std::io::ErrorKind::InvalidData,
                                            "sync source changed during upload",
                                        )),
                                        (None, hash, total, snapshot, digest),
                                    )),
                                    Err(error) => {
                                        Some((Err(error), (None, hash, total, snapshot, digest)))
                                    }
                                }
                            }
                            Ok(count) => {
                                buffer.truncate(count);
                                total = match total.checked_add(count as u64) {
                                    Some(value) if value <= snapshot.size => value,
                                    _ => {
                                        return Some((
                                            Err(std::io::Error::new(
                                                std::io::ErrorKind::InvalidData,
                                                "sync source grew during upload",
                                            )),
                                            (None, hash, total, snapshot, digest),
                                        ));
                                    }
                                };
                                hash.update(&buffer);
                                Some((
                                    Ok(bytes::Bytes::from(buffer)),
                                    (Some(file), hash, total, snapshot, digest),
                                ))
                            }
                        }
                    }
                },
            );
            Ok(Box::pin(stream) as crate::transport::RequestBody)
        })
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
struct PlannedUpload {
    name: String,
    relative: std::path::PathBuf,
    snapshot: FileSnapshot,
    digest: crate::types::Sha1Digest,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
async fn sync_platform(
    client: &crate::Client,
    bucket: &crate::types::BucketId,
    prefix: &str,
    root: &std::path::Path,
    options: SyncOptions,
    comparator: Comparator,
    concurrency: usize,
) -> Result<SyncResult, SyncError> {
    use futures_util::TryStreamExt;
    use std::collections::HashMap;
    use std::sync::Arc;
    let mut result = SyncResult::default();
    let cancellation = options.cancellation.unwrap_or_default();
    let cancel_error = || crate::Error::new(crate::ErrorKind::Cancelled, "sync cancelled");
    if cancellation.is_cancelled() {
        return Err(SyncError::new(cancel_error(), result));
    }
    let root_path = root.to_owned();
    let opening = tokio::task::spawn_blocking(move || {
        cap_std::fs::Dir::open_ambient_dir(root_path, cap_std::ambient_authority())
    });
    let root = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(SyncError::new(cancel_error(), result)),
        opened = opening => match opened {
            Ok(Ok(root)) => Arc::new(root),
            Ok(Err(error)) => return Err(SyncError::new(io_error("opening sync root failed", error), result)),
            Err(error) => return Err(SyncError::new(io_error("opening sync root failed", std::io::Error::other(error)), result)),
        },
    };
    let prefix = if prefix.is_empty() || prefix.ends_with('/') {
        prefix.to_owned()
    } else {
        format!("{prefix}/")
    };
    let files = client.files();
    let stream = files
        .list_names_for_sync(
            bucket,
            crate::files::ListOptions::default().prefix(prefix.clone()),
        )
        .map_err(|error| SyncError::new(error, SyncResult::default()))?;
    futures_util::pin_mut!(stream);
    let mut remote = HashMap::new();
    loop {
        let entry = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(SyncError::new(cancel_error(), result)),
            entry = stream.try_next() => entry.map_err(|error| SyncError::new(error, SyncResult::default()))?,
        };
        match entry {
            None => break,
            Some(crate::files::SyncListedEntry::File(file)) => {
                remote.insert(file.file_name.clone(), Ok(*file));
            }
            Some(crate::files::SyncListedEntry::Unreadable { name, error }) => {
                remote.insert(name, Err(error));
            }
        }
    }
    let walker_root = root.clone();
    let walker = tokio::task::spawn_blocking(move || walk_files(&walker_root));
    let entries = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(SyncError::new(cancel_error(), result)),
        entries = walker => match entries {
            Ok(Ok(entries)) => entries,
            Ok(Err(error)) => return Err(SyncError::new(io_error("walking sync root failed", error), result)),
            Err(error) => return Err(SyncError::new(io_error("walking sync root failed", std::io::Error::other(error)), result)),
        },
    };
    let mut planned = Vec::new();
    for entry in entries {
        if cancellation.is_cancelled() {
            return Err(SyncError::new(cancel_error(), result));
        }
        let relative = entry.relative;
        let snapshot = match entry.snapshot {
            Ok(snapshot) => snapshot,
            Err(error) => {
                result.failed.push(SyncFileFailure {
                    path: relative,
                    error: io_error("reading sync source failed", error),
                });
                continue;
            }
        };
        let name = match remote_name(&prefix, &relative) {
            Ok(name) => name,
            Err(error) => {
                result.failed.push(SyncFileFailure {
                    path: relative,
                    error,
                });
                continue;
            }
        };
        let local_name = match remote_name("", &relative) {
            Ok(name) => name,
            Err(error) => {
                result.failed.push(SyncFileFailure {
                    path: relative,
                    error,
                });
                continue;
            }
        };
        let millis = match snapshot
            .modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        {
            Some(value) => value,
            None => {
                result.failed.push(SyncFileFailure {
                    path: relative,
                    error: crate::Error::invalid_config(
                        "sync source modification time is out of range",
                    ),
                });
                continue;
            }
        };
        let needs_hash = comparator == Comparator::Sha1;
        let mut digest = None;
        if needs_hash {
            let hash_root = root.clone();
            let hash_relative = relative.clone();
            let hash_snapshot = snapshot.clone();
            let hashing = tokio::task::spawn_blocking(move || {
                hash_opened(&hash_root, &hash_relative, &hash_snapshot)
            });
            let value = tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(SyncError::new(cancel_error(), result)),
                value = hashing => value,
            };
            match value {
                Ok(Ok(value)) => digest = Some(value),
                Ok(Err(error)) => {
                    result.failed.push(SyncFileFailure {
                        path: relative,
                        error: io_error("hashing sync source failed", error),
                    });
                    continue;
                }
                Err(error) => {
                    result.failed.push(SyncFileFailure {
                        path: relative,
                        error: io_error("hashing sync source failed", std::io::Error::other(error)),
                    });
                    continue;
                }
            }
        }
        if let Some(entry) = remote.remove(&name) {
            let remote = match entry {
                Ok(remote) => remote,
                Err(error) => {
                    result.failed.push(SyncFileFailure {
                        path: relative,
                        error,
                    });
                    continue;
                }
            };
            let checked_root = root.clone();
            let checked_relative = relative.clone();
            let checked_snapshot = snapshot.clone();
            let checking = tokio::task::spawn_blocking(move || {
                remote_matches_checked(
                    comparator,
                    millis,
                    digest,
                    &remote,
                    &checked_root,
                    &checked_relative,
                    &checked_snapshot,
                )
            });
            let checked = tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(SyncError::new(cancel_error(), result)),
                value = checking => match value {
                    Ok(value) => value,
                    Err(error) => Err(io_error("rechecking sync source failed", std::io::Error::other(error))),
                },
            };
            match checked {
                Ok(true) => {
                    result.skipped.push(local_name);
                    continue;
                }
                Ok(false) => {}
                Err(error) => {
                    result.failed.push(SyncFileFailure {
                        path: relative,
                        error,
                    });
                    continue;
                }
            }
        }
        if options.dry_run {
            let check_root = root.clone();
            let check_relative = relative.clone();
            let check_snapshot = snapshot.clone();
            let checking = tokio::task::spawn_blocking(move || {
                dry_run_source_check(&check_root, &check_relative, &check_snapshot)
            });
            let checked = tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(SyncError::new(cancel_error(), result)),
                value = checking => match value {
                    Ok(value) => value,
                    Err(error) => Err(io_error("rechecking sync source failed", std::io::Error::other(error))),
                },
            };
            match checked {
                Ok(()) => result.uploaded.push(local_name),
                Err(error) => result.failed.push(SyncFileFailure {
                    path: relative,
                    error,
                }),
            }
            continue;
        }
        if digest.is_none() {
            let hash_root = root.clone();
            let hash_relative = relative.clone();
            let hash_snapshot = snapshot.clone();
            let hashing = tokio::task::spawn_blocking(move || {
                hash_opened(&hash_root, &hash_relative, &hash_snapshot)
            });
            let value = tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(SyncError::new(cancel_error(), result)),
                value = hashing => value,
            };
            match value {
                Ok(Ok(value)) => digest = Some(value),
                Ok(Err(error)) => {
                    result.failed.push(SyncFileFailure {
                        path: relative,
                        error: io_error("hashing sync source failed", error),
                    });
                    continue;
                }
                Err(error) => {
                    result.failed.push(SyncFileFailure {
                        path: relative,
                        error: io_error("hashing sync source failed", std::io::Error::other(error)),
                    });
                    continue;
                }
            }
        }
        planned.push(PlannedUpload {
            name,
            relative,
            snapshot,
            digest: digest.expect("planned upload was hashed"),
        });
    }
    let mut tasks = tokio::task::JoinSet::new();
    let cleanup_tracker = crate::files::upload::CleanupTracker::default();
    let mut pending = planned.into_iter();
    loop {
        while tasks.len() < concurrency {
            let Some(item) = pending.next() else { break };
            let files = client.files();
            let bucket = bucket.clone();
            let root = root.clone();
            let cleanup_tracker = cleanup_tracker.clone();
            let cancel_signal = cancellation.state.subscribe();
            tasks.spawn(async move {
                let local_name =
                    remote_name("", &item.relative).expect("planned relative name was validated");
                let millis = item
                    .snapshot
                    .modified
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("planned modification time was validated")
                    .as_millis();
                let size = item.snapshot.size;
                let body = SyncBody {
                    root,
                    relative: item.relative.clone(),
                    snapshot: item.snapshot,
                    digest: item.digest,
                };
                let upload_options = crate::UploadOptions::default()
                    .file_info("src_last_modified_millis", millis.to_string())
                    .cleanup_tracker(cleanup_tracker)
                    .cancel_signal(cancel_signal);
                let outcome = files
                    .upload(&bucket, &item.name, body, upload_options)
                    .await;
                (item.relative, local_name, size, outcome)
            });
        }
        if tasks.is_empty() {
            break;
        }
        let joined = tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                let mut cleanup_failed = cleanup_tracker.wait().await;
                tasks.abort_all();
                let mut outcome_unknown = false;
                while let Some(joined) = tasks.join_next().await {
                    match joined {
                        Ok((path, name, size, outcome)) => match outcome { Ok(_) => { result.uploaded.push(name); result.bytes_uploaded = result.bytes_uploaded.saturating_add(size); }, Err(error) if error.kind() == crate::ErrorKind::Cancelled => {}, Err(error) => result.failed.push(SyncFileFailure { path, error }) },
                        Err(_) => outcome_unknown = true,
                    }
                }
                cleanup_failed |= cleanup_tracker.wait().await;
                let error = if cleanup_failed {
                    crate::Error::new(crate::ErrorKind::Cancelled, "sync cancelled; multipart cleanup failed or timed out; remote outcome may be unknown")
                } else if outcome_unknown {
                    crate::Error::new(crate::ErrorKind::Cancelled, "sync cancelled; aborted uploads may have unknown remote outcomes")
                } else { cancel_error() };
                return Err(SyncError::new(error, result));
            }
            joined = tasks.join_next() => joined,
        };
        match joined {
            Some(Ok((path, name, size, outcome))) => match outcome {
                Ok(_) => {
                    result.uploaded.push(name);
                    result.bytes_uploaded = result.bytes_uploaded.saturating_add(size);
                }
                Err(error) => result.failed.push(SyncFileFailure { path, error }),
            },
            Some(Err(error)) => {
                return Err(SyncError::new(
                    io_error("sync upload task failed", std::io::Error::other(error)),
                    result,
                ));
            }
            None => break,
        }
    }
    result.sort();
    if result.failed.is_empty() {
        Ok(result)
    } else {
        Err(SyncError::new(
            crate::Error::new(
                crate::ErrorKind::PartialFailure,
                "one or more sync files failed",
            ),
            result,
        ))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn remote_matches_checked(
    mode: Comparator,
    modified_millis: i64,
    digest: Option<crate::types::Sha1Digest>,
    remote: &crate::types::file::FileVersion,
    root: &cap_std::fs::Dir,
    relative: &std::path::Path,
    snapshot: &FileSnapshot,
) -> Result<bool, crate::Error> {
    if !remote_matches(mode, snapshot.size, modified_millis, digest, remote)? {
        return Ok(false);
    }
    dry_run_source_check(root, relative, snapshot)?;
    Ok(true)
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn dry_run_source_check(
    root: &cap_std::fs::Dir,
    relative: &std::path::Path,
    snapshot: &FileSnapshot,
) -> Result<(), crate::Error> {
    let file = safe_open_anchored(root, relative)
        .map_err(|e| io_error("rechecking sync source failed", e))?;
    if !snapshot
        .matches(&file)
        .map_err(|e| io_error("rechecking sync source failed", e))?
    {
        return Err(io_error(
            "rechecking sync source failed",
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "sync source changed after walk",
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_names_join_components_and_enforce_byte_limit() {
        use std::path::Path;
        assert_eq!(
            remote_name("prefix", Path::new("dir/file.txt")).unwrap(),
            "prefix/dir/file.txt"
        );
        assert_eq!(
            remote_name("prefix/", Path::new("file.txt")).unwrap(),
            "prefix/file.txt"
        );
        assert!(remote_name("", Path::new(&"é".repeat(513))).is_err());
        assert!(remote_name("", Path::new("../escape")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unix_literal_backslash_is_not_a_separator() {
        let value = remote_name("", std::path::Path::new(r"dir\file")).unwrap();
        assert_eq!(value, r"dir\file");
    }

    #[cfg(windows)]
    #[test]
    fn windows_components_map_to_forward_slashes() {
        let value = remote_name("", std::path::Path::new(r"dir\file")).unwrap();
        assert_eq!(value, "dir/file");
    }

    #[test]
    fn compare_modes_table_test() {
        use crate::types::{ContentSha1, Sha1Digest, file::FileVersion};
        let mut remote: FileVersion =
            serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
        let sha = Sha1Digest::from_hex("a9993e364706816aba3e25717850c26c9cd0d89d").unwrap();
        let millis = 1_761_955_200_000;
        assert!(remote_matches(Comparator::None, 9, 7, None, &remote).unwrap());
        assert!(remote_matches(Comparator::Size, 3, 7, None, &remote).unwrap());
        assert!(!remote_matches(Comparator::Size, 4, 7, None, &remote).unwrap());
        assert!(remote_matches(Comparator::ModTime, 3, millis, None, &remote).unwrap());
        assert!(!remote_matches(Comparator::ModTime, 3, millis + 1, None, &remote).unwrap());
        remote
            .file_info
            .insert("src_last_modified_millis".into(), "bad".into());
        assert!(remote_matches(Comparator::ModTime, 3, millis, None, &remote).is_err());
        remote.file_info.remove("src_last_modified_millis");
        assert!(!remote_matches(Comparator::ModTime, 3, millis, None, &remote).unwrap());
        assert!(remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
        remote.content_sha1 = ContentSha1::None;
        assert!(!remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
        remote
            .file_info
            .insert("large_file_sha1".into(), sha.to_string());
        assert!(remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
        assert!(
            !remote_matches(
                Comparator::Sha1,
                3,
                millis,
                Some(Sha1Digest([0; 20])),
                &remote
            )
            .unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn dry_run_source_check_rejects_a_replacement() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), b"abc").unwrap();
        let anchor =
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
        let relative = std::path::Path::new("file");
        let snapshot = snapshot_file(&safe_open_anchored(&anchor, relative).unwrap()).unwrap();
        assert!(dry_run_source_check(&anchor, relative, &snapshot).is_ok());
        std::fs::write(root.path().join("other"), b"xyz").unwrap();
        std::fs::rename(root.path().join("other"), root.path().join("file")).unwrap();
        assert!(dry_run_source_check(&anchor, relative, &snapshot).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn skip_checks_source_identity_after_the_walk() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), b"abc").unwrap();
        let anchor =
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
        let relative = std::path::Path::new("file");
        let snapshot = snapshot_file(&safe_open_anchored(&anchor, relative).unwrap()).unwrap();
        let remote: crate::types::file::FileVersion =
            serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
        assert!(
            remote_matches_checked(
                Comparator::Size,
                0,
                None,
                &remote,
                &anchor,
                relative,
                &snapshot
            )
            .unwrap()
        );
        std::fs::write(root.path().join("other"), b"xyz").unwrap();
        std::fs::rename(root.path().join("other"), root.path().join("file")).unwrap();
        assert!(
            remote_matches_checked(
                Comparator::Size,
                0,
                None,
                &remote,
                &anchor,
                relative,
                &snapshot
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn upload_stream_rejects_path_replacement_after_open() {
        use crate::files::upload::UploadBody;
        use futures_util::StreamExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), b"first").unwrap();
        let anchor = std::sync::Arc::new(
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap(),
        );
        let relative = std::path::PathBuf::from("file");
        let file = safe_open_anchored(&anchor, &relative).unwrap();
        let snapshot = snapshot_file(&file).unwrap();
        let digest = hash_opened(&anchor, &relative, &snapshot).unwrap();
        let body = SyncBody {
            root: anchor,
            relative,
            snapshot,
            digest,
        };
        let mut stream = body.open().await.unwrap();
        std::fs::write(root.path().join("new"), b"other").unwrap();
        std::fs::rename(root.path().join("new"), root.path().join("file")).unwrap();
        let mut saw_error = false;
        while let Some(chunk) = stream.next().await {
            if chunk.is_err() {
                saw_error = true;
            }
        }
        assert!(saw_error, "a replaced path must fail the upload stream");
    }

    #[cfg(unix)]
    #[test]
    fn hashing_rejects_a_replaced_file_before_upload() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), b"abc").unwrap();
        let anchor =
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
        let first = safe_open_anchored(&anchor, std::path::Path::new("file")).unwrap();
        let snapshot = snapshot_file(&first).unwrap();
        assert_eq!(
            hash_opened(&anchor, std::path::Path::new("file"), &snapshot)
                .unwrap()
                .to_string(),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        std::fs::write(root.path().join("replacement"), b"xyz").unwrap();
        std::fs::rename(root.path().join("replacement"), root.path().join("file")).unwrap();
        assert!(hash_opened(&anchor, std::path::Path::new("file"), &snapshot).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn walk_skips_inner_symlinks_and_keeps_regular_paths() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("nested")).unwrap();
        std::fs::write(root.path().join("nested/file"), b"ok").unwrap();
        std::fs::write(root.path().join("top"), b"ok").unwrap();
        std::fs::write(outside.path().join("secret"), b"no").unwrap();
        symlink(outside.path(), root.path().join("outside")).unwrap();
        symlink(root.path().join("top"), root.path().join("link")).unwrap();
        let anchor =
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
        let items = walk_files(&anchor).unwrap();
        let names: Vec<_> = items
            .into_iter()
            .map(|item| {
                assert!(item.snapshot.is_ok());
                item.relative
            })
            .collect();
        assert_eq!(
            names,
            vec![
                std::path::PathBuf::from("nested/file"),
                std::path::PathBuf::from("top")
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn sync_detects_replacement_even_when_size_matches() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), b"first").unwrap();
        let anchor =
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
        let first = safe_open_anchored(&anchor, std::path::Path::new("file")).unwrap();
        let snapshot = snapshot_file(&first).unwrap();
        std::fs::write(root.path().join("replacement"), b"other").unwrap();
        std::fs::rename(root.path().join("replacement"), root.path().join("file")).unwrap();
        let second = safe_open_anchored(&anchor, std::path::Path::new("file")).unwrap();
        assert!(!snapshot.matches(&second).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn sync_reopen_stays_anchored_when_root_path_is_replaced() {
        use std::io::Read;
        use std::os::unix::fs::symlink;
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("root");
        let moved = parent.path().join("moved");
        let outside = parent.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(root.join("file"), b"inside").unwrap();
        std::fs::write(outside.join("file"), b"outside").unwrap();
        let anchor =
            cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority()).unwrap();
        std::fs::rename(&root, moved).unwrap();
        symlink(outside, &root).unwrap();
        let mut file = safe_open_anchored(&anchor, std::path::Path::new("file")).unwrap();
        let mut value = String::new();
        file.read_to_string(&mut value).unwrap();
        assert_eq!(value, "inside");
    }

    #[cfg(unix)]
    #[test]
    fn reopened_files_reject_symlinks_in_every_component_and_fifos() {
        use std::os::unix::fs::symlink;
        use std::path::Path;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("safe")).unwrap();
        std::fs::write(root.path().join("safe/file"), b"inside").unwrap();
        std::fs::write(outside.path().join("file"), b"outside").unwrap();
        let anchor =
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
        assert!(safe_open_anchored(&anchor, Path::new("safe/file")).is_ok());
        symlink(outside.path().join("file"), root.path().join("leaf-link")).unwrap();
        symlink(outside.path(), root.path().join("dir-link")).unwrap();
        assert!(safe_open_anchored(&anchor, Path::new("leaf-link")).is_err());
        assert!(safe_open_anchored(&anchor, Path::new("dir-link/file")).is_err());
        assert!(
            std::process::Command::new("mkfifo")
                .arg(root.path().join("pipe"))
                .status()
                .unwrap()
                .success()
        );
        assert!(safe_open_anchored(&anchor, Path::new("pipe")).is_err());
    }

    #[tokio::test]
    async fn cancellation_handle_wakes_waiters_and_retains_state() {
        let token = SyncCancellation::new();
        let clone = token.clone();
        assert!(!token.is_cancelled());
        let waiter = tokio::spawn(async move { clone.cancelled().await });
        token.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
            .await
            .unwrap()
            .unwrap();
        assert!(token.is_cancelled());
        tokio::time::timeout(std::time::Duration::from_secs(2), token.cancelled())
            .await
            .unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn supported_platform_guard_accepts_current_target() {
        assert!(platform_guard().is_ok());
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    #[test]
    fn unsupported_platform_guard_reports_target() {
        let error = platform_guard().unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Unsupported);
        assert!(error.to_string().contains(std::env::consts::OS));
        assert!(error.to_string().contains(std::env::consts::ARCH));
    }

    #[test]
    fn options_reject_zero_and_conflicting_values() {
        assert_eq!(
            SyncOptions::default().validate().unwrap(),
            (Comparator::ModTime, 4)
        );
        assert!(SyncOptions::default().concurrency(0).validate().is_err());
        assert!(
            SyncOptions::default()
                .concurrency(2)
                .concurrency(3)
                .validate()
                .is_err()
        );
        assert!(
            SyncOptions::default()
                .compare(Comparator::Size)
                .compare(Comparator::Sha1)
                .validate()
                .is_err()
        );
        assert!(
            SyncOptions::default()
                .concurrency(2)
                .concurrency(2)
                .compare(Comparator::Size)
                .compare(Comparator::Size)
                .validate()
                .is_ok()
        );
    }
}
