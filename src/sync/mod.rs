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
            if size != remote.content_length {
                return Ok(false);
            }
            let remote_digest = match remote.content_sha1 {
                ContentSha1::Digest(value) => Some(value),
                // An explicit unverified digest cannot justify a skip, even with matching
                // length or a caller-provided large_file_sha1.
                ContentSha1::Unverified(_) => return Ok(false),
                ContentSha1::None => match remote.file_info.get("large_file_sha1") {
                    None => None,
                    Some(value) if value == "none" => None,
                    Some(value) => Some(Sha1Digest::from_hex(value).map_err(|_| {
                        crate::Error::serialization("invalid remote large file checksum")
                    })?),
                },
                _ => return Ok(false),
            };
            Ok(remote_digest == Some(local))
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn open_dir_anchored(
    root: &cap_std::fs::Dir,
    relative: &std::path::Path,
) -> std::io::Result<cap_std::fs::Dir> {
    use cap_fs_ext::DirExt;
    use std::path::Component;

    let mut dir = root.try_clone()?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid relative sync path",
            ));
        };
        dir = dir.open_dir_nofollow(name)?;
    }
    Ok(dir)
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn safe_open_anchored(
    root: &cap_std::fs::Dir,
    relative: &std::path::Path,
) -> std::io::Result<std::fs::File> {
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt, OpenOptionsSyncExt};
    use cap_std::fs::OpenOptions;

    let (Some(parent), Some(name)) = (relative.parent(), relative.file_name()) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid relative sync path",
        ));
    };
    let dir = open_dir_anchored(root, parent)?;
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No).nonblock(true);
    let file = dir.open_with(name, &options)?.into_std();
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "sync source is not a regular file",
        ));
    }
    Ok(file)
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
fn walk_files(
    root: &cap_std::fs::Dir,
    cancellation: &SyncCancellation,
) -> std::io::Result<Vec<WalkItem>> {
    walk_files_with_directory_open(root, cancellation, open_dir_anchored)
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn walk_files_with_directory_open(
    root: &cap_std::fs::Dir,
    cancellation: &SyncCancellation,
    open: impl Fn(&cap_std::fs::Dir, &std::path::Path) -> std::io::Result<cap_std::fs::Dir>,
) -> std::io::Result<Vec<WalkItem>> {
    // Queue paths instead of handles so wide directories cannot exhaust the descriptor limit.
    let mut pending = vec![std::path::PathBuf::new()];
    let mut found = Vec::new();
    while let Some(parent) = pending.pop() {
        check_blocking_cancellation(cancellation)?;
        let (dir, entries) =
            match open(root, &parent).and_then(|dir| dir.entries().map(|entries| (dir, entries))) {
                Ok(opened) => opened,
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
            check_blocking_cancellation(cancellation)?;
            let entry = entry?;
            let name = entry.file_name();
            let relative = parent.join(&name);
            #[cfg(all(test, feature = "simulator"))]
            let walk_pause = TEST_WALK_PAUSE.lock().unwrap().clone();
            #[cfg(all(test, feature = "simulator"))]
            if let Some(hook) = walk_pause.filter(|hook| hook.relative == relative) {
                hook.started.notify_one();
                let (lock, condition) = &*hook.release;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = condition.wait(released).unwrap();
                }
                hook.finished
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            check_blocking_cancellation(cancellation)?;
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
                pending.push(relative);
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
fn check_blocking_cancellation(cancellation: &SyncCancellation) -> std::io::Result<()> {
    if cancellation.is_cancelled() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "sync cancelled",
        ));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
async fn run_cancellable_blocking<T: Send + 'static>(
    cancellation: &SyncCancellation,
    work: impl FnOnce(&SyncCancellation) -> T + Send + 'static,
) -> Result<Result<T, tokio::task::JoinError>, ()> {
    let worker_cancel = cancellation.clone();
    let mut task = tokio::task::spawn_blocking(move || work(&worker_cancel));
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => { let _ = task.await; Err(()) },
        result = &mut task => Ok(result),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn hash_reader(
    mut reader: impl std::io::Read,
    length: u64,
    cancellation: &SyncCancellation,
) -> std::io::Result<crate::types::Sha1Digest> {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    let mut total = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        check_blocking_cancellation(cancellation)?;
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total = total.checked_add(n as u64).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "sync source length overflow",
            )
        })?;
        if total > length {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "sync source grew",
            ));
        }
        hasher.update(&buffer[..n]);
    }
    check_blocking_cancellation(cancellation)?;
    if total != length {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "sync source changed while hashing",
        ));
    }
    Ok(crate::types::Sha1Digest(hasher.finalize().into()))
}

#[cfg(all(
    test,
    feature = "simulator",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
// Tests pause real filesystem work so cancellation and handle draining can be observed.
#[derive(Clone)]
struct TestFsPause {
    relative: std::path::PathBuf,
    started: std::sync::Arc<tokio::sync::Notify>,
    release: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    finished: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
#[cfg(all(
    test,
    feature = "simulator",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
static TEST_HASH_PAUSE: std::sync::Mutex<Option<TestFsPause>> = std::sync::Mutex::new(None);
#[cfg(all(
    test,
    feature = "simulator",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
static TEST_WALK_PAUSE: std::sync::Mutex<Option<TestFsPause>> = std::sync::Mutex::new(None);
#[cfg(all(
    test,
    feature = "simulator",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
static TEST_WALK_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn hash_opened(
    root: &cap_std::fs::Dir,
    relative: &std::path::Path,
    snapshot: &FileSnapshot,
    cancellation: &SyncCancellation,
) -> std::io::Result<crate::types::Sha1Digest> {
    check_blocking_cancellation(cancellation)?;
    let mut file = safe_open_anchored(root, relative)?;
    if !snapshot.matches(&file)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "sync source changed after walk",
        ));
    }
    #[cfg(all(test, feature = "simulator"))]
    let hash_pause = TEST_HASH_PAUSE.lock().unwrap().clone();
    #[cfg(all(test, feature = "simulator"))]
    if let Some(hook) = hash_pause.filter(|hook| hook.relative == relative) {
        hook.started.notify_one();
        let (lock, condition) = &*hook.release;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = condition.wait(released).unwrap();
        }
        hook.finished
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    let digest = hash_reader(&mut file, snapshot.size, cancellation)?;
    if !snapshot.matches(&file)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "sync source changed while hashing",
        ));
    }
    Ok(digest)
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
    unverified: Vec<String>,
    skipped: Vec<String>,
    failed: Vec<SyncFileFailure>,
    bytes_uploaded: u64,
}
impl SyncResult {
    /// Files uploaded, or planned for upload in a dry run.
    pub fn uploaded(&self) -> &[String] {
        &self.uploaded
    }
    /// Uploaded files whose integrity could not be verified.
    ///
    /// Each path is also in [`Self::uploaded`], and its bytes are included in
    /// [`Self::bytes_uploaded`]. Do not add these lists or subtract these bytes
    /// when calculating the total uploaded files or bytes.
    pub fn unverified(&self) -> &[String] {
        &self.unverified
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
        self.unverified.sort();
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

/// Synchronize a local directory to a bucket prefix without deleting remote objects.
///
/// A differing local file replaces the current remote version even if the remote version is newer.
/// A dry run reports planned uploads without sending writes. Callers should retain a clone of a
/// [`SyncCancellation`] handle and call `cancel` to receive partial results on cancellation.
/// Cancellation waits for active directory walks and hashing to stop; a filesystem call already
/// in progress must return before it can stop. It also waits for an in-flight multipart start and
/// bounded cleanup. If a start response is
/// lost or cleanup fails, the cancellation error reports that the remote outcome may be unknown.
/// Dropping this future cannot return partial results; cleanup of started multipart uploads is
/// best effort and requires the runtime to remain alive. Windows execution requires a Windows host.
///
/// SHA-1 comparison trusts `fileInfo.large_file_sha1` when `contentSha1` is
/// `none`, as the B2 CLI does. Uploads whose integrity could not be verified
/// appear in [`SyncResult::unverified`].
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
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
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
    {
        let _ = (client, bucket, prefix, root, comparator, concurrency);
        unsupported_platform_sync()
    }
}

#[cfg(any(
    test,
    not(any(target_os = "linux", target_os = "macos", target_os = "windows"))
))]
fn unsupported_platform_sync() -> Result<SyncResult, SyncError> {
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
    let entries = match run_cancellable_blocking(&cancellation, move |cancel| {
        walk_files(&walker_root, cancel)
    })
    .await
    {
        Err(()) => return Err(SyncError::new(cancel_error(), result)),
        Ok(Ok(Ok(entries))) => entries,
        Ok(Ok(Err(error))) => {
            return Err(SyncError::new(
                io_error("walking sync root failed", error),
                result,
            ));
        }
        Ok(Err(error)) => {
            return Err(SyncError::new(
                io_error("walking sync root failed", std::io::Error::other(error)),
                result,
            ));
        }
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
            let value = match run_cancellable_blocking(&cancellation, move |cancel| {
                hash_opened(&hash_root, &hash_relative, &hash_snapshot, cancel)
            })
            .await
            {
                Ok(value) => value,
                Err(()) => return Err(SyncError::new(cancel_error(), result)),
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
            let value = match run_cancellable_blocking(&cancellation, move |cancel| {
                hash_opened(&hash_root, &hash_relative, &hash_snapshot, cancel)
            })
            .await
            {
                Ok(value) => value,
                Err(()) => return Err(SyncError::new(cancel_error(), result)),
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
                        Ok((path, name, size, outcome)) => match outcome {
                            Ok(upload) => {
                                if upload.whole_file_verification() == crate::files::upload::UploadVerification::Unavailable {
                                    result.unverified.push(name.clone());
                                }
                                result.uploaded.push(name);
                                result.bytes_uploaded = result.bytes_uploaded.saturating_add(size);
                            }
                            Err(error) if error.kind() == crate::ErrorKind::Cancelled => {},
                            Err(error) => result.failed.push(SyncFileFailure { path, error }),
                        },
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
                Ok(upload) => {
                    if upload.whole_file_verification()
                        == crate::files::upload::UploadVerification::Unavailable
                    {
                        result.unverified.push(name.clone());
                    }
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

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[tokio::test]
    async fn cancellation_stops_and_drains_blocking_hash() {
        use std::io::Read;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };
        struct GatedReader {
            started: Arc<tokio::sync::Notify>,
            release: std::sync::mpsc::Receiver<()>,
            reads: Arc<AtomicUsize>,
            dropped: Arc<AtomicBool>,
        }
        impl Read for GatedReader {
            fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
                self.reads.fetch_add(1, Ordering::SeqCst);
                self.started.notify_one();
                self.release.recv().unwrap();
                output[0] = 1;
                Ok(1)
            }
        }
        impl Drop for GatedReader {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }
        let token = SyncCancellation::new();
        let started = Arc::new(tokio::sync::Notify::new());
        let reads = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicBool::new(false));
        let (release, receive) = std::sync::mpsc::channel();
        let worker = GatedReader {
            started: started.clone(),
            release: receive,
            reads: reads.clone(),
            dropped: dropped.clone(),
        };
        let for_task = token.clone();
        let job = tokio::spawn(async move {
            run_cancellable_blocking(&for_task, move |cancel| hash_reader(worker, 10, cancel)).await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        token.cancel();
        tokio::task::yield_now().await;
        assert!(
            !job.is_finished(),
            "sync returned while blocking read was still in progress"
        );
        release.send(()).unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(5), job)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "hash continued reading after cancellation"
        );
        assert!(
            dropped.load(Ordering::SeqCst),
            "reader remained alive after return"
        );
    }

    #[cfg(all(
        feature = "simulator",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    #[tokio::test]
    async fn sync_waits_for_active_hash_on_cancellation() {
        use std::sync::{
            Arc, Condvar, Mutex,
            atomic::{AtomicBool, Ordering},
        };
        let sim = crate::transport::Simulator::new();
        let bucket = sim.seed("sync-blocking-drain");
        let client = crate::Client::new(
            "id",
            "simulator-key",
            crate::ClientOptions::new()
                .transport(Arc::new(sim.clone()))
                .api_base("http://b2sim.invalid")
                .danger_accept_any_host(),
        )
        .await
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let filename = std::path::PathBuf::from("sync-cancellation-hash-sentinel");
        std::fs::write(root.path().join(&filename), b"data").unwrap();
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let finished = Arc::new(AtomicBool::new(false));
        *TEST_HASH_PAUSE.lock().unwrap() = Some(TestFsPause {
            relative: filename,
            started: started.clone(),
            release: release.clone(),
            finished: finished.clone(),
        });
        let cancellation = SyncCancellation::new();
        let options = SyncOptions::default()
            .compare(Comparator::Sha1)
            .cancellation(cancellation.clone());
        let path = root.path().to_owned();
        let mut job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        cancellation.cancel();
        let returned_early = tokio::time::timeout(std::time::Duration::from_millis(100), &mut job)
            .await
            .is_ok();
        let (lock, signal) = &*release;
        *lock.lock().unwrap() = true;
        signal.notify_all();
        assert!(
            !returned_early,
            "sync returned before its blocking hash exited"
        );
        let error = tokio::time::timeout(std::time::Duration::from_secs(5), job)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Cancelled);
        assert!(finished.load(Ordering::SeqCst));
        assert_eq!(sim.calls().get("b2_upload_file"), None);
        *TEST_HASH_PAUSE.lock().unwrap() = None;
    }

    #[cfg(all(
        feature = "simulator",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    #[tokio::test]
    async fn sync_waits_for_active_walk_on_cancellation() {
        let _serial = TEST_WALK_TEST_LOCK.lock().await;
        use std::sync::{
            Arc, Condvar, Mutex,
            atomic::{AtomicBool, Ordering},
        };
        let sim = crate::transport::Simulator::new();
        let bucket = sim.seed("sync-walk-drain");
        let client = crate::Client::new(
            "id",
            "simulator-key",
            crate::ClientOptions::new()
                .transport(Arc::new(sim.clone()))
                .api_base("http://b2sim.invalid")
                .danger_accept_any_host(),
        )
        .await
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let filename = std::path::PathBuf::from("sync-cancellation-walk-sentinel");
        std::fs::write(root.path().join(&filename), b"data").unwrap();
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let finished = Arc::new(AtomicBool::new(false));
        *TEST_WALK_PAUSE.lock().unwrap() = Some(TestFsPause {
            relative: filename,
            started: started.clone(),
            release: release.clone(),
            finished: finished.clone(),
        });
        let cancellation = SyncCancellation::new();
        let options = SyncOptions::default().cancellation(cancellation.clone());
        let path = root.path().to_owned();
        let mut job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        cancellation.cancel();
        let returned_early = tokio::time::timeout(std::time::Duration::from_millis(100), &mut job)
            .await
            .is_ok();
        let (lock, signal) = &*release;
        *lock.lock().unwrap() = true;
        signal.notify_all();
        assert!(
            !returned_early,
            "sync returned before its blocking walk exited"
        );
        let error = tokio::time::timeout(std::time::Duration::from_secs(5), job)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Cancelled);
        assert!(finished.load(Ordering::SeqCst));
        assert_eq!(sim.calls().get("b2_upload_file"), None);
        *TEST_WALK_PAUSE.lock().unwrap() = None;
    }

    #[cfg(all(
        feature = "simulator",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    #[tokio::test]
    async fn active_walk_stops_cooperatively_after_cancellation() {
        use std::sync::{Arc, Condvar, Mutex, atomic::AtomicBool};
        let _serial = TEST_WALK_TEST_LOCK.lock().await;
        let root = tempfile::tempdir().unwrap();
        let relative = std::path::PathBuf::from("direct-walk-cancel-sentinel");
        std::fs::write(root.path().join(&relative), b"data").unwrap();
        let anchor =
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        *TEST_WALK_PAUSE.lock().unwrap() = Some(TestFsPause {
            relative,
            started: started.clone(),
            release: release.clone(),
            finished: Arc::new(AtomicBool::new(false)),
        });
        let token = SyncCancellation::new();
        let worker_token = token.clone();
        let job =
            tokio::task::spawn_blocking(move || walk_files(&anchor, &worker_token).map(|_| ()));
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        token.cancel();
        let (lock, condition) = &*release;
        *lock.lock().unwrap() = true;
        condition.notify_all();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), job)
            .await
            .unwrap()
            .unwrap();
        *TEST_WALK_PAUSE.lock().unwrap() = None;
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn cancelled_walk_stops_before_enumerating() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), b"data").unwrap();
        let anchor =
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
        let token = SyncCancellation::new();
        token.cancel();
        assert_eq!(
            walk_files(&anchor, &token).err().unwrap().kind(),
            std::io::ErrorKind::Interrupted
        );
    }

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
    fn sync_error_preserves_the_cause_and_unverified_uploads() {
        use std::error::Error as _;
        let result = SyncResult {
            uploaded: vec!["z".into(), "a".into(), "b".into()],
            unverified: vec!["z".into(), "a".into()],
            ..Default::default()
        };
        let error = SyncError::new(crate::Error::invalid_config("invalid prefix"), result);
        assert_eq!(
            error.source().unwrap().to_string(),
            error.error().to_string()
        );
        let partial = error.into_result();
        assert_eq!(partial.unverified(), ["a", "z"]);
        assert_eq!(partial.uploaded(), ["a", "b", "z"]);
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn hashing_reads_regular_data_in_blocks() {
        struct Counter {
            data: std::io::Cursor<Vec<u8>>,
            reads: usize,
        }
        impl std::io::Read for Counter {
            fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
                self.reads += 1;
                self.data.read(output)
            }
        }
        let mut input = Counter {
            data: std::io::Cursor::new(vec![0; 100_000]),
            reads: 0,
        };
        hash_reader(&mut input, 100_000, &SyncCancellation::new()).unwrap();
        // The in-memory reader always fills the request. Two blocks plus EOF suffice.
        assert!(input.reads <= 3, "{} reads for 100 KB", input.reads);
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[tokio::test]
    async fn replay_checks_the_digest_and_refuses_growth_before_yielding_extra_bytes() {
        use crate::files::upload::UploadBody;
        use futures_util::StreamExt;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("file");
        std::fs::write(&path, b"abc").unwrap();
        let root = std::sync::Arc::new(
            cap_std::fs::Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority()).unwrap(),
        );
        let relative = std::path::PathBuf::from("file");
        let snapshot = snapshot_file(&safe_open_anchored(&root, &relative).unwrap()).unwrap();
        let digest = crate::types::Sha1Digest([0; 20]);
        let body = SyncBody {
            root,
            relative,
            snapshot,
            digest,
        };
        assert!(body.replayable());
        assert_eq!(body.checksum(), Some(digest));
        let mut first = body.open().await.unwrap();
        assert_eq!(first.next().await.unwrap().unwrap().as_ref(), b"abc");
        assert_eq!(
            first.next().await.unwrap().unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        let mut replay = body.open().await.unwrap();
        std::fs::write(&path, b"longer").unwrap();
        assert_eq!(
            replay.next().await.unwrap().unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn denied_child_is_retained_and_siblings_are_visited() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("unreadable")).unwrap();
        std::fs::write(root.path().join("sibling"), b"ok").unwrap();
        let dir =
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
        let entries =
            walk_files_with_directory_open(&dir, &SyncCancellation::new(), |root, path| {
                if path == std::path::Path::new("unreadable") {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "test denial",
                    ))
                } else {
                    open_dir_anchored(root, path)
                }
            })
            .unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].relative, std::path::Path::new("sibling"));
        assert!(entries[0].snapshot.is_ok());
        assert_eq!(entries[1].relative, std::path::Path::new("unreadable"));
        assert_eq!(
            entries[1].snapshot.as_ref().unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn walk_reports_root_errors() {
        let file = tempfile::tempfile().unwrap();
        let bad_root = cap_std::fs::Dir::from_std_file(file);
        assert!(walk_files(&bad_root, &SyncCancellation::new()).is_err());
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
        remote
            .file_info
            .insert("large_file_sha1".into(), "none".into());
        assert!(!remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
        remote.file_info.remove("large_file_sha1");
        assert!(!remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
        remote
            .file_info
            .insert("large_file_sha1".into(), sha.to_string());
        assert!(remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
        remote.content_sha1 = ContentSha1::HexDigitsAtEnd;
        assert!(!remote_matches(Comparator::Sha1, 3, millis, Some(sha), &remote).unwrap());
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

    #[test]
    fn sha1_comparison_does_not_skip_matching_unverified_digest() {
        use crate::types::{Sha1Digest, file::FileVersion};

        let mut response: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
        // The listing for remote "xyz" claims the SHA-1 of local "abc".
        response["contentLength"] = serde_json::json!(3);
        response["contentSha1"] =
            serde_json::json!("unverified:a9993e364706816aba3e25717850c26c9cd0d89d");
        let remote: FileVersion = serde_json::from_value(response).unwrap();
        let local = Sha1Digest::from_hex("a9993e364706816aba3e25717850c26c9cd0d89d").unwrap();

        assert!(!remote_matches(Comparator::Sha1, 3, 0, Some(local), &remote).unwrap());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn wide_walk_succeeds_with_low_fd_limit() {
        const CHILD: &str = "B2_SDK_TEST_WIDE_WALK_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new("sh")
                .args(["-c", r#"ulimit -n 64 && exec "$1" --exact "$2""#, "sh"])
                .arg(std::env::current_exe().unwrap())
                .arg("sync::tests::wide_walk_succeeds_with_low_fd_limit")
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }

        let root = tempfile::tempdir().unwrap();
        for n in 0..100 {
            let child = root.path().join(format!("dir-{n:03}"));
            std::fs::create_dir(&child).unwrap();
            std::fs::write(child.join("file"), b"ok").unwrap();
        }
        let anchor =
            cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
        let items = walk_files(&anchor, &SyncCancellation::new()).unwrap();
        let files = items.iter().filter(|item| item.snapshot.is_ok()).count();
        assert_eq!(files, 100, "{} paths failed", items.len() - files);
        assert_eq!(items.len(), 100);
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
        let digest = hash_opened(&anchor, &relative, &snapshot, &SyncCancellation::new()).unwrap();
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
            hash_opened(
                &anchor,
                std::path::Path::new("file"),
                &snapshot,
                &SyncCancellation::new()
            )
            .unwrap()
            .to_string(),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        std::fs::write(root.path().join("replacement"), b"xyz").unwrap();
        std::fs::rename(root.path().join("replacement"), root.path().join("file")).unwrap();
        assert!(
            hash_opened(
                &anchor,
                std::path::Path::new("file"),
                &snapshot,
                &SyncCancellation::new()
            )
            .is_err()
        );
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
        let items = walk_files(&anchor, &SyncCancellation::new()).unwrap();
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
    #[tokio::test]
    async fn supported_platform_guard_accepts_current_target() {
        let sim = crate::transport::Simulator::new();
        let bucket = sim.seed("platform-check");
        let client = crate::Client::new(
            "id",
            "simulator-key",
            crate::ClientOptions::new()
                .transport(std::sync::Arc::new(sim.clone()))
                .api_base("http://b2sim.invalid")
                .danger_accept_any_host(),
        )
        .await
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), b"abc").unwrap();
        let result = sync(&client, &bucket, "", root.path(), SyncOptions::default())
            .await
            .unwrap();
        assert!(result.failed().is_empty());
        assert_eq!(result.uploaded(), &["file"]);
        assert_eq!(result.bytes_uploaded(), 3);
        assert_eq!(sim.calls().get("b2_upload_file"), Some(&1));
    }

    #[test]
    fn unsupported_platform_guard_reports_target() {
        let error = unsupported_platform_sync().unwrap_err();
        assert!(error.result().uploaded().is_empty());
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
