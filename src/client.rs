//! The `Client`: construction, authorization, the shared session and the coalesced single-refresh
//! 401 gate (R1–R4, R6–R9).
//!
//! A [`Client`] wraps an `Arc<ClientInner>`, so cloning is cheap and every clone shares one
//! authorized session (R3). It is concrete (no type parameters), `Clone + Send + Sync + Debug +
//! 'static`, and every public async method's future is `Send` (R2). Construction authorizes once
//! (or reuses a cached session) and populates the session (R1, R8).
//!
//! On a non-upload `401`, [`Client::post_json`] re-authorizes **at most once per operation** and
//! shares each refresh result among requests that used the same session generation.
//! Only `bad_auth_token` and `expired_auth_token` trigger a refresh. A second eligible
//! 401 in the same operation is returned as an error.

use crate::auth::store::StoredSession;
use crate::auth::{AuthSession, InMemoryStore, SessionStore, SessionStoreError};
use crate::error::Error;
use crate::retry::{self, CallClass, RetryPolicy, Sleeper, TokioSleeper};
use crate::secret::Secret;
use crate::transport::HttpTransport;
use crate::transport::host::{self, HostPolicy};
use crate::transport::user_agent;
use crate::types::ApplicationKeyId;
use crate::types::auth::AuthorizeAccountResponse;
use crate::types::error_body::ErrorBody;
use bytes::Bytes;
use http::{HeaderValue, Method, Request, Response, StatusCode, header};
use sha2::Digest;
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

#[cfg(feature = "reqwest-backend")]
use crate::transport::ReqwestTransport;

/// The default authorize endpoint base.
const DEFAULT_API_BASE: &str = "https://api.backblazeb2.com";
const DEFAULT_TIMEOUT_API: Duration = Duration::from_secs(1200);

/// The persistence step that failed during a successful refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PersistenceOperation {
    /// Clearing the stale cached session failed.
    Clear,
    /// Saving the refreshed session failed.
    Save,
}

/// A non-fatal persistence failure recorded during refresh.
#[derive(Debug)]
#[non_exhaustive]
pub struct PersistenceWarning {
    /// The persistence operation that failed.
    pub operation: PersistenceOperation,
    /// The classified error; its source retains the store's error when available.
    pub error: Error,
}

/// Warnings drained from a client and the count discarded after the queue reached its limit.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct PersistenceWarnings {
    /// The earliest 64 warnings since the last drain, in recorded order.
    pub warnings: Vec<PersistenceWarning>,
    /// Additional warnings omitted after the limit, counted with saturation.
    pub dropped: u64,
}

fn record_persistence_warning(
    queue: &Mutex<PersistenceWarnings>,
    operation: PersistenceOperation,
    error: Error,
) {
    let mut state = queue.lock().unwrap_or_else(|e| e.into_inner());
    if state.warnings.len() < 64 {
        state.warnings.push(PersistenceWarning { operation, error });
    } else {
        state.dropped = state.dropped.saturating_add(1);
    }
}

/// Options for [`Client::new`]: a custom transport, an API-base override, a `User-Agent` suffix, a
/// session store, and the simulator-only host-allowlist override for the local simulator (R8).
#[derive(Default)]
pub struct ClientOptions {
    transport: Option<Arc<dyn HttpTransport>>,
    api_base: Option<String>,
    user_agent_suffix: Option<String>,
    store: Option<Arc<dyn SessionStore>>,
    danger_accept_any_host: bool,
    connect_timeout: Option<Duration>,
    timeout_api: Option<Duration>,
    timeout_transfer: Option<Duration>,
    retry_policy: Option<RetryPolicy>,
}

impl std::fmt::Debug for ClientOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientOptions")
            .field("transport", &self.transport.as_ref().map(|_| "<custom>"))
            .field(
                "api_base",
                &self.api_base.as_deref().map(crate::secret::redact_url),
            )
            .field("user_agent_suffix", &self.user_agent_suffix)
            .field("store", &self.store.as_ref().map(|_| "<custom>"))
            .field("danger_accept_any_host", &self.danger_accept_any_host)
            .field("connect_timeout", &self.connect_timeout)
            .field("timeout_api", &self.timeout_api)
            .field("timeout_transfer", &self.timeout_transfer)
            .field("retry_policy", &self.retry_policy)
            .finish()
    }
}

impl ClientOptions {
    /// Default options: the `reqwest` backend, the production API base, an in-memory session store
    /// and strict host validation.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the connection deadline (default: 46 seconds, matching b2-sdk-python).
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    /// Sets the API response idle deadline (default: 1200 seconds for long-running copy calls).
    pub fn timeout_api(mut self, timeout: Duration) -> Self {
        self.timeout_api = Some(timeout);
        self
    }

    /// Sets the transfer idle deadline (default: 128 seconds, matching b2-sdk-python).
    pub fn timeout_transfer(mut self, timeout: Duration) -> Self {
        self.timeout_transfer = Some(timeout);
        self
    }

    /// Selects the retry policy for API, transfer, and authorization calls (default: [`RetryPolicy::default`]).
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry_policy = Some(policy);
        self
    }

    /// Validates options before a client sends any request.
    pub fn build(self) -> Result<Self, Error> {
        for (name, timeout) in [
            ("connect_timeout", self.connect_timeout),
            ("timeout_api", self.timeout_api),
            ("timeout_transfer", self.timeout_transfer),
        ] {
            if timeout.is_some_and(|value| value.is_zero()) {
                return Err(Error::invalid_config(format!("{name} must be nonzero")));
            }
        }
        if self.transport.is_some()
            && (self.connect_timeout.is_some()
                || self.timeout_api.is_some()
                || self.timeout_transfer.is_some())
        {
            return Err(Error::invalid_config(
                "timeout_api/timeout_transfer/connect_timeout cannot be set when a custom transport is injected; configure timeouts on the transport directly",
            ));
        }
        Ok(self)
    }

    /// Injects a custom [`HttpTransport`] (the test seam uses this to supply the simulator).
    ///
    /// ```
    /// # use b2_sdk::client::*;
    /// # use b2_sdk::{transport::HttpTransport, auth::SessionStore}; use std::sync::Arc;
    /// # fn configure(options: ClientOptions, transport: Arc<dyn HttpTransport>) {
    /// let options = options.with_transport(transport);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_transport(mut self, transport: Arc<dyn HttpTransport>) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Overrides the base URL `b2_authorize_account` is sent to.
    ///
    /// ```
    /// # use b2_sdk::client::*;
    /// # use b2_sdk::{transport::HttpTransport, auth::SessionStore}; use std::sync::Arc;
    /// # fn configure(options: ClientOptions, api_base: impl Into<String>) {
    /// let options = options.with_api_base(api_base);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_api_base(mut self, api_base: impl Into<String>) -> Self {
        self.api_base = Some(api_base.into());
        self
    }

    /// Appends a caller suffix to the `User-Agent` (rejected at construction if it contains CR/LF).
    ///
    /// ```
    /// # use b2_sdk::client::*;
    /// # use b2_sdk::{transport::HttpTransport, auth::SessionStore}; use std::sync::Arc;
    /// # fn configure(options: ClientOptions, suffix: impl Into<String>) {
    /// let options = options.with_user_agent_suffix(suffix);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_user_agent_suffix(mut self, suffix: impl Into<String>) -> Self {
        self.user_agent_suffix = Some(suffix.into());
        self
    }

    /// Supplies a custom [`SessionStore`] in place of the in-memory default.
    ///
    /// ```
    /// # use b2_sdk::client::*;
    /// # use b2_sdk::{transport::HttpTransport, auth::SessionStore}; use std::sync::Arc;
    /// # fn configure(options: ClientOptions, store: Arc<dyn SessionStore>) {
    /// let options = options.with_session_store(store);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_session_store(mut self, store: Arc<dyn SessionStore>) -> Self {
        self.store = Some(store);
        self
    }

    /// Relaxes host validation to permit `http`, non-443 ports and any host. For the in-crate
    /// simulator only — never a production option.
    #[cfg_attr(docsrs, doc(cfg(feature = "simulator")))]
    #[cfg(any(debug_assertions, feature = "simulator"))]
    ///
    /// ```
    /// # use b2_sdk::client::*;
    /// # use b2_sdk::{transport::HttpTransport, auth::SessionStore}; use std::sync::Arc;
    /// # fn configure(options: ClientOptions) {
    /// let options = options.with_danger_accept_any_host();
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_danger_accept_any_host(mut self) -> Self {
        self.danger_accept_any_host = true;
        self
    }
}

/// Credentials: the key ID (not secret) and the application key (redacted).
#[derive(Debug)]
struct Credentials {
    key_id: ApplicationKeyId,
    key: Secret<String>,
}

#[derive(Debug, Default)]
struct RefreshAttempt {
    cell: tokio::sync::OnceCell<Result<(), Error>>,
    stalled: AtomicBool,
}

/// The session plus the generation that produced it; both move together under one lock so a reader
/// never pairs a session with the wrong generation.
#[derive(Debug)]
struct SessionState {
    session: Arc<AuthSession>,
    generation: Arc<RefreshAttempt>,
}

enum PersistenceJob {
    Clear {
        key_id: String,
        completed: tokio::sync::oneshot::Sender<()>,
    },
    Save {
        snapshot: Box<StoredSession>,
        completed: tokio::sync::oneshot::Sender<()>,
    },
}

fn spawn_persistence_worker(
    store: Arc<dyn SessionStore>,
    warnings: Arc<Mutex<PersistenceWarnings>>,
) -> tokio::sync::mpsc::UnboundedSender<PersistenceJob> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<PersistenceJob>();
    tokio::runtime::Handle::current().spawn(async move {
        while let Some(job) = rx.recv().await {
            let store = store.clone();
            let warnings = warnings.clone();
            let operation = match &job {
                PersistenceJob::Clear { .. } => PersistenceOperation::Clear,
                PersistenceJob::Save { .. } => PersistenceOperation::Save,
            };
            let job_warnings = warnings.clone();
            let result = tokio::task::spawn_blocking(move || {
                let (operation, result, completed) = match job {
                    PersistenceJob::Clear { key_id, completed } => (
                        PersistenceOperation::Clear,
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            store.clear(&key_id)
                        })),
                        completed,
                    ),
                    PersistenceJob::Save {
                        snapshot,
                        completed,
                    } => (
                        PersistenceOperation::Save,
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            store.save(&snapshot)
                        })),
                        completed,
                    ),
                };
                if let Err(error) = result
                    .map_err(|_| {
                        Error::new(crate::ErrorKind::SessionStore, "session store task failed")
                    })
                    .and_then(|result| result.map_err(store_error))
                {
                    record_persistence_warning(&job_warnings, operation, error);
                }
                let _ = completed.send(());
            })
            .await;
            if result.is_err() {
                record_persistence_warning(
                    &warnings,
                    operation,
                    Error::new(crate::ErrorKind::SessionStore, "session store task failed"),
                );
            }
        }
    });
    tx
}

/// The shared client state behind the `Arc`.
struct ClientInner {
    transport: Arc<dyn HttpTransport>,
    credentials: Credentials,
    api_base: String,
    user_agent: String,
    host_policy: HostPolicy,
    store: Arc<dyn SessionStore>,
    persistence_warnings: Arc<Mutex<PersistenceWarnings>>,
    persistence_tx: Mutex<tokio::sync::mpsc::UnboundedSender<PersistenceJob>>,
    session: RwLock<SessionState>,
    /// Serializes refreshes so concurrent 401s coalesce onto one `b2_authorize_account` (R4).
    refresh_lock: tokio::sync::Mutex<()>,
    /// Retry/backoff defaults (Core SDKs §9) for the operation-level executor (errors-retries R5).
    policy: RetryPolicy,
    timeout_api: Duration,
    /// Where the executor's backoff waits go; the real client uses real (or paused) time.
    sleeper: Arc<dyn Sleeper>,
    /// Seeds each operation's own jitter stream, so concurrent retries never share state (R10).
    seed: AtomicU64,
    #[cfg(feature = "unstable-data-plane")]
    upload_urls: std::sync::Mutex<
        std::collections::HashMap<String, crate::types::upload::UploadUrlResponse>,
    >,
}

impl std::fmt::Debug for ClientInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("ClientInner");
        debug
            .field("transport", &self.transport)
            .field("credentials", &self.credentials)
            .field("api_base", &crate::secret::redact_url(&self.api_base))
            .field("user_agent", &self.user_agent)
            .field("host_policy", &self.host_policy)
            .field("store", &self.store)
            .field("persistence_warnings", &self.persistence_warnings)
            .field("session", &self.session)
            .field("refresh_lock", &self.refresh_lock)
            .field("policy", &self.policy)
            .field("timeout_api", &self.timeout_api)
            .field("sleeper", &self.sleeper)
            .field("seed", &self.seed);
        #[cfg(feature = "unstable-data-plane")]
        debug.field("upload_urls", &self.upload_urls);
        debug.finish()
    }
}

impl ClientInner {
    /// A fresh, unshared jitter seed for one operation.
    fn next_seed(&self) -> u64 {
        self.seed.fetch_add(1, Ordering::Relaxed)
    }
}

/// An async B2 client. Cheap to clone; clones share one authorized session.
#[derive(Clone)]
pub struct Client {
    inner: Arc<ClientInner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

impl Client {
    /// Constructs a client for `key_id` / `key`, authorizing immediately unless a valid cached
    /// session is found in the store (R1, R8). This requires a Tokio runtime; session-store
    /// operations run on its blocking pool.
    pub async fn new(
        key_id: impl Into<String>,
        key: impl Into<String>,
        options: ClientOptions,
    ) -> Result<Self, Error> {
        let options = options.build()?;
        let policy = options.retry_policy.unwrap_or_default();
        let credentials = Credentials {
            key_id: ApplicationKeyId::new(key_id.into())?,
            key: Secret::new(key.into()),
        };
        // R7: a CR/LF or otherwise invalid suffix fails here, before any network call.
        let user_agent = user_agent::build(options.user_agent_suffix.as_deref())?;
        #[cfg(any(debug_assertions, feature = "simulator"))]
        let host_policy = if options.danger_accept_any_host {
            HostPolicy::Danger
        } else {
            HostPolicy::Strict
        };
        #[cfg(not(any(debug_assertions, feature = "simulator")))]
        let host_policy = HostPolicy::Strict;
        let api_base = options
            .api_base
            .unwrap_or_else(|| DEFAULT_API_BASE.to_string());
        host::validate(&api_base, host_policy)?;
        let transport = resolve_transport(
            options.transport,
            host_policy,
            options.connect_timeout,
            options.timeout_api,
            options.timeout_transfer,
        )?;
        let store = options
            .store
            .unwrap_or_else(|| Arc::new(InMemoryStore::new()) as Arc<dyn SessionStore>);

        // R8: reuse a cached session only for the same key with URLs that still pass validation;
        // anything else (absent, corrupt, key-mismatched, bad host) falls back to a fresh authorize.
        let key_id = credentials.key_id.as_str().to_owned();
        let read_store = store.clone();
        let key_hash = application_key_hash(&credentials.key);
        let cached = match tokio::task::spawn_blocking(move || read_store.load(&key_id))
            .await
            .map_err(|_| Error::new(crate::ErrorKind::SessionStore, "session store task failed"))?
        {
            Ok(value) => value
                .filter(|stored| {
                    stored.application_key_id == credentials.key_id.as_str()
                        && stored.application_key_hash.as_deref() == Some(key_hash.as_str())
                })
                .and_then(|stored| session_from_stored(stored, host_policy).ok()),
            Err(SessionStoreError::Invalid(_)) => None,
            Err(error) => return Err(store_error(error)),
        };
        let session = match cached {
            Some(session) => session,
            None => {
                let session = do_authorize(
                    &transport,
                    &credentials,
                    &api_base,
                    &user_agent,
                    host_policy,
                    &policy,
                )
                .await?;
                save_store(store.clone(), to_stored(&credentials, &session)).await?;
                session
            }
        };

        // The worker owns each queued clear/save through completion. Dropping a timed-out
        // refresh waiter cannot cancel an in-flight store call or reorder a newer save.
        let persistence_warnings = Arc::new(Mutex::new(PersistenceWarnings::default()));
        let persistence_tx = spawn_persistence_worker(store.clone(), persistence_warnings.clone());

        Ok(Self {
            inner: Arc::new(ClientInner {
                transport,
                credentials,
                api_base,
                user_agent,
                host_policy,
                store,
                persistence_warnings,
                persistence_tx: Mutex::new(persistence_tx),
                session: RwLock::new(SessionState {
                    session: Arc::new(session),
                    generation: Arc::default(),
                }),
                refresh_lock: tokio::sync::Mutex::new(()),
                policy,
                timeout_api: options.timeout_api.unwrap_or(DEFAULT_TIMEOUT_API),
                sleeper: Arc::new(TokioSleeper),
                seed: AtomicU64::new(std::collections::hash_map::RandomState::new().hash_one(())),
                #[cfg(feature = "unstable-data-plane")]
                upload_urls: std::sync::Mutex::new(std::collections::HashMap::new()),
            }),
        })
    }

    /// Atomically drain non-fatal session-store failures from refreshes shared by all clones.
    ///
    /// A successful operation can still leave a stale on-disk cache after clear or save fails.
    /// Poll this method to observe such failures; the first 64 are retained and `dropped` counts
    /// additional failures. A cancelled operation's blocking store task may report its failure
    /// after that operation is dropped, so poll again after the task finishes. Errors supplied by
    /// a custom store may contain sensitive information. Errors during initial client construction
    /// remain fatal and are returned directly.
    ///
    /// ```no_run
    /// # fn inspect(client: &b2_sdk::Client) {
    /// let report = client.take_persistence_warnings();
    /// for warning in report.warnings {
    ///     eprintln!("cache step {:?}: {:?}", warning.operation, warning.error.kind());
    /// }
    /// if report.dropped != 0 { eprintln!("additional cache failures: {}", report.dropped); }
    /// # }
    /// ```
    pub fn take_persistence_warnings(&self) -> PersistenceWarnings {
        let mut state = self
            .inner
            .persistence_warnings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *state)
    }

    /// The authorized account ID.
    pub fn account_id(&self) -> crate::types::AccountId {
        self.inner.current().0.account_id.clone()
    }

    /// The bucket CRUD sub-client (a cheap view sharing this client's session).
    pub fn buckets(&self) -> crate::buckets::BucketsClient {
        crate::buckets::BucketsClient::new(self.clone())
    }

    /// Access file operations.
    #[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
    #[cfg(feature = "unstable-data-plane")]
    pub fn files(&self) -> crate::files::FilesClient {
        crate::files::FilesClient::new(self.clone())
    }

    /// Access native download URL and authorization operations.
    #[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
    #[cfg(feature = "unstable-data-plane")]
    pub fn urls(&self) -> crate::urls::UrlClient {
        crate::urls::UrlClient::new(self.clone())
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn download_base(&self) -> String {
        self.inner
            .current()
            .0
            .download_url
            .trim_end_matches('/')
            .to_owned()
    }

    /// Return a trusted named bucket identity from the current authorization session.
    ///
    /// Returns `None` when the ID is absent, its name is unavailable, or the key is unrestricted.
    /// This performs no request. Custom transports and session stores are trusted inputs.
    #[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
    #[cfg(feature = "unstable-data-plane")]
    pub fn allowed_bucket_ref(
        &self,
        id: &crate::types::BucketId,
    ) -> Option<crate::types::bucket::BucketRef> {
        let session = self.inner.current().0;
        let entry = session
            .allowed
            .buckets
            .as_ref()?
            .iter()
            .find(|entry| &entry.id == id)?;
        crate::types::bucket::BucketRef::from_trusted(entry.id.clone(), entry.name.as_deref()?)
    }

    /// Access application-key operations.
    #[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
    #[cfg(feature = "unstable-data-plane")]
    pub fn keys(&self) -> crate::keys::KeysClient {
        crate::keys::KeysClient::new(self.clone())
    }

    /// The key's scope from the current session (which buckets it is limited to).
    pub(crate) fn allowed(&self) -> crate::types::auth::Allowed {
        self.inner.current().0.allowed.clone()
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn recommended_part_size(&self) -> u64 {
        let size = self.inner.current().0.recommended_part_size;
        if size == 0 {
            100_000_000
        } else {
            size.clamp(5_000_000, 5_000_000_000)
        }
    }

    /// Validate an adopted upload endpoint before building a request carrying its token.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn validate_upload_url(&self, url: &str) -> Result<(), Error> {
        host::validate(url, self.inner.host_policy)
            .map(|_| ())
            .map_err(|_| Error::invalid_url_host("invalid upload host"))
    }

    /// Take an idle upload endpoint exclusively; a dropped request cannot return it.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn take_upload_url(
        &self,
        bucket: &crate::types::BucketId,
    ) -> Option<crate::types::upload::UploadUrlResponse> {
        self.inner
            .upload_urls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(bucket.as_str())
    }

    /// Cache only a successful endpoint, with a bounded number of buckets.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn return_upload_url(
        &self,
        bucket: &crate::types::BucketId,
        endpoint: crate::types::upload::UploadUrlResponse,
    ) {
        let mut pool = self
            .inner
            .upload_urls
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if pool.len() < 64 || pool.contains_key(bucket.as_str()) {
            pool.insert(bucket.as_str().to_owned(), endpoint);
        }
    }

    /// Borrow the per-client retry configuration for a streaming upload.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn upload_retry_settings(&self) -> (&RetryPolicy, &dyn Sleeper, u64) {
        (
            &self.inner.policy,
            self.inner.sleeper.as_ref(),
            self.inner.next_seed(),
        )
    }

    /// Classify an upload API response without exposing account, upload, or SSE-C secrets.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn upload_response_error(
        &self,
        response: &Response<Bytes>,
        additional: &[&str],
        headers: Option<&http::HeaderMap>,
        is_data_request: bool,
    ) -> Error {
        let session = self.inner.current().0;
        let mut secrets = vec![session.token()];
        secrets.extend_from_slice(additional);
        Error::from_upload_response(response, &secrets, headers, is_data_request)
    }

    /// Sanitize errors from account-authenticated upload operations without losing safe B2 codes.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn upload_operation_error(
        &self,
        error: Error,
        headers: Option<&http::HeaderMap>,
    ) -> Error {
        let session = self.inner.current().0;
        error.sanitize_upload_operation(&[session.token()], headers)
    }

    /// Send one validated streaming upload request without using account-token refresh.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) async fn execute_upload(
        &self,
        mut request: Request<crate::transport::RequestBody>,
    ) -> Result<Response<Bytes>, Error> {
        let user_agent = http::HeaderValue::from_str(&self.inner.user_agent)
            .map_err(|_| Error::invalid_config("invalid user agent"))?;
        request.headers_mut().insert(header::USER_AGENT, user_agent);
        self.inner
            .transport
            .execute_upload(request)
            .await
            .map_err(|error| {
                if error.is_upload_unsupported() {
                    Error::invalid_config("transport does not support streaming uploads")
                } else {
                    Error::from(error).without_upload_transport_details()
                }
            })
    }

    /// Send a streaming download request through the shared authorization-refresh gate.
    #[cfg(feature = "unstable-data-plane")]
    async fn download_response(
        &self,
        method: Method,
        path: &str,
        range: Option<&str>,
        extra_headers: Option<&http::HeaderMap>,
        refreshed: &AtomicBool,
    ) -> Result<Response<crate::transport::ResponseBody>, Error> {
        use futures_util::StreamExt;
        loop {
            let (session, generation) = self.inner.current();
            let url = format!("{}{}", session.download_url.trim_end_matches('/'), path);
            host::validate(&url, self.inner.host_policy)
                .map_err(|_| Error::invalid_url_host("invalid download host"))?;
            let mut token = HeaderValue::from_str(session.token()).map_err(|_| {
                Error::invalid_config("authorization token is not a valid header value")
            })?;
            token.set_sensitive(true);
            let mut builder = Request::builder()
                .method(method.clone())
                .uri(url)
                .header(header::AUTHORIZATION, token)
                .header(header::USER_AGENT, self.inner.user_agent.as_str())
                .header(header::ACCEPT_ENCODING, "identity");
            if let Some(range) = range {
                builder = builder.header(header::RANGE, range);
            }
            if let Some(headers) = extra_headers {
                for (name, value) in headers {
                    builder = builder.header(name, value.clone());
                }
            }
            let request = builder
                .body(Bytes::new())
                .map_err(|_| Error::invalid_config("building download request"))?;
            let response = self
                .inner
                .transport
                .execute_stream(request)
                .await
                .map_err(|_| Error::transport("streaming download request failed"))?;
            if response.status() != StatusCode::UNAUTHORIZED {
                return Ok(response);
            }
            let (parts, mut body) = response.into_parts();
            let mut data = bytes::BytesMut::new();
            while let Some(chunk) = body.next().await {
                let chunk = chunk
                    .map_err(|_| Error::transport("download authorization response failed"))?;
                if data.len().saturating_add(chunk.len()) > 65_536 {
                    return Err(Error::api_status(
                        401,
                        "download authorization response is too large",
                    ));
                }
                data.extend_from_slice(&chunk);
            }
            let buffered = Response::from_parts(parts, data.freeze());
            if should_reauth(&buffered) {
                self.inner.refresh(&session, generation, refreshed).await?;
                continue;
            }
            let (parts, body) = buffered.into_parts();
            let stream: crate::transport::ResponseBody =
                Box::pin(futures_util::stream::once(async move { Ok(body) }));
            return Ok(Response::from_parts(parts, stream));
        }
    }

    /// Apply the transfer backoff before retrying a broken response body.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) async fn download_retry_delay(&self, failed_attempt: u32) {
        let mut jitter = retry::policy::Jitter::new(self.inner.next_seed());
        let delay = self.inner.policy.jittered(
            self.inner.policy.backoff(failed_attempt),
            jitter.next_unit(),
        );
        self.inner.sleeper.sleep(delay).await;
    }

    /// Execute a download request with the remaining transfer retry budget.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) async fn download_with_retry(
        &self,
        path: &str,
        range: Option<&str>,
        budget: u32,
        extra_headers: Option<&http::HeaderMap>,
    ) -> (Result<Response<crate::transport::ResponseBody>, Error>, u32) {
        self.download_with_method(Method::GET, path, range, budget, extra_headers)
            .await
    }

    /// Execute a GET or HEAD using the transfer retry and authorization policy.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) async fn download_with_method(
        &self,
        method: Method,
        path: &str,
        range: Option<&str>,
        budget: u32,
        extra_headers: Option<&http::HeaderMap>,
    ) -> (Result<Response<crate::transport::ResponseBody>, Error>, u32) {
        use std::sync::atomic::{AtomicU32, Ordering};
        let attempts = AtomicU32::new(0);
        let refreshed = AtomicBool::new(false);
        let mut policy = self.inner.policy;
        policy.transfer_tries = budget;
        let result = retry::run(
            &policy,
            self.inner.sleeper.as_ref(),
            CallClass::Transfer,
            retry::Idempotency::Idempotent,
            self.inner.next_seed(),
            |_| async {
                attempts.fetch_add(1, Ordering::SeqCst);
                let response = self
                    .download_response(method.clone(), path, range, extra_headers, &refreshed)
                    .await?;
                if !is_retryable_status(response.status().as_u16()) {
                    return Ok(response);
                }
                Err(self.download_error(response, path, extra_headers).await)
            },
        )
        .await;
        (result, attempts.load(Ordering::SeqCst))
    }

    /// Read a bounded error body and classify it without exposing request or SSE-C secrets.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) async fn download_error(
        &self,
        response: Response<crate::transport::ResponseBody>,
        path: &str,
        extra_headers: Option<&http::HeaderMap>,
    ) -> Error {
        use futures_util::StreamExt;
        let (parts, mut body) = response.into_parts();
        let mut data = bytes::BytesMut::new();
        while let Some(chunk) = body.next().await {
            let Ok(chunk) = chunk else {
                return Error::transport("download error response failed");
            };
            if data.len().saturating_add(chunk.len()) > 65_536 {
                break;
            }
            data.extend_from_slice(&chunk);
        }
        let mut buffered = Response::from_parts(parts, data.freeze());
        // Redact the sent authorization token by value, matching the buffered API path
        // (record_api_diagnostics): the streaming path otherwise never threads the request
        // credential in, so an echoed download token could survive in Display/Debug.
        let mut request_headers = http::HeaderMap::new();
        let (session, _) = self.inner.current();
        if let Ok(mut token) = HeaderValue::from_str(session.token()) {
            token.set_sensitive(true);
            request_headers.insert(header::AUTHORIZATION, token);
        }
        Error::record_api_diagnostics(&mut buffered, &request_headers, &[]);
        Error::from_download_response(&buffered, path, extra_headers, extra_headers.is_none())
    }

    /// Sends an authorized JSON `POST` to the B2 Native API `endpoint` (for example
    /// `"b2_list_buckets"`), re-authorizing once on a refresh-eligible `401` (R4).
    ///
    /// Returns the response whatever its status; the caller classifies a non-`401` error status.
    /// Returns an [`crate::ErrorKind::Api`] error when a refresh-eligible `401` persists after
    /// re-authorization or when authorization fails. An authorization failure preserves its
    /// original status and B2 diagnostics. Exchange failures return a
    /// [`crate::ErrorKind::Transport`] error.
    pub async fn post_json(&self, endpoint: &str, body: Bytes) -> Result<Response<Bytes>, Error> {
        self.api_request_versioned(4, endpoint, body, Method::POST, &AtomicBool::new(false))
            .await
    }

    async fn api_request_versioned(
        &self,
        version: u8,
        endpoint: &str,
        body: Bytes,
        method: Method,
        refreshed: &AtomicBool,
    ) -> Result<Response<Bytes>, Error> {
        loop {
            let (session, generation) = self.inner.current();
            let request = self.inner.build_api_request(
                version,
                endpoint,
                &session,
                body.clone(),
                method.clone(),
            )?;
            let request_headers = request.headers().clone();
            let mut response = self.inner.transport.execute(request).await?;

            if response.status() == StatusCode::UNAUTHORIZED && should_reauth(&response) {
                self.inner.refresh(&session, generation, refreshed).await?;
                continue;
            }
            if !response.status().is_success() {
                Error::record_api_diagnostics(&mut response, &request_headers, &body);
            }
            return Ok(response);
        }
    }

    /// Sends an authorized JSON API call through the operation-level retry executor
    /// (`foundation/errors-retries` R3, R5, R6, R8). All attempts share a single `401` auth refresh
    /// budget (R4). `endpoint` is the B2 method name
    /// (for example `"b2_list_buckets"`); its idempotency decides the retry set.
    ///
    /// A success or a non-retryable HTTP status is returned as `Ok(response)` for the caller to
    /// classify; a transport/timeout failure or an exhausted retryable status returns `Err`.
    pub(crate) async fn send_api(
        &self,
        endpoint: &str,
        body: Bytes,
    ) -> Result<Response<Bytes>, Error> {
        self.send_api_versioned(4, endpoint, body).await
    }

    /// Execute an authorized GET with the normal API retry and refresh policies.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) async fn get_api(&self, path: &str) -> Result<Response<Bytes>, Error> {
        let refreshed = AtomicBool::new(false);
        retry::run(
            &self.inner.policy,
            self.inner.sleeper.as_ref(),
            CallClass::Api,
            retry::Idempotency::Idempotent,
            self.inner.next_seed(),
            |_| async {
                let response = self
                    .api_request_versioned(4, path, Bytes::new(), Method::GET, &refreshed)
                    .await?;
                if is_retryable_status(response.status().as_u16()) {
                    Err(Error::from_api_response(&response))
                } else {
                    Ok(response)
                }
            },
        )
        .await
    }

    pub(crate) async fn send_api_versioned(
        &self,
        version: u8,
        endpoint: &str,
        body: Bytes,
    ) -> Result<Response<Bytes>, Error> {
        let idempotency = retry::idempotency_of(endpoint);
        // Finishing is the final step of a transfer. Preserve its non-idempotent
        // classification while giving explicit transient refusals the transfer budget.
        let class = if endpoint == "b2_finish_large_file" {
            CallClass::Transfer
        } else {
            CallClass::Api
        };
        let seed = self.inner.next_seed();
        let refreshed = AtomicBool::new(false);
        retry::run(
            &self.inner.policy,
            self.inner.sleeper.as_ref(),
            class,
            idempotency,
            seed,
            |_| async {
                let response = self
                    .api_request_versioned(
                        version,
                        endpoint,
                        body.clone(),
                        Method::POST,
                        &refreshed,
                    )
                    .await?;
                if is_retryable_status(response.status().as_u16()) {
                    // Return permanent statuses for the caller to classify.
                    Err(Error::from_api_response(&response))
                } else {
                    Ok(response)
                }
            },
        )
        .await
    }
}

/// The transient retry set: 408, 429 and 5xx (R3). A `401` is excluded — it is the auth gate's.
fn is_retryable_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

impl ClientInner {
    /// Snapshots the current session and its generation atomically.
    fn current(&self) -> (Arc<AuthSession>, Arc<RefreshAttempt>) {
        let state = self.session.read().unwrap_or_else(|e| e.into_inner());
        (state.session.clone(), state.generation.clone())
    }

    /// Coalesced re-authorize (R4). The caller passes the generation that produced its 401; if the
    /// session has already advanced past it, another task refreshed and this one just retries.
    async fn refresh(
        &self,
        request_session: &Arc<AuthSession>,
        attempt: Arc<RefreshAttempt>,
        refreshed: &AtomicBool,
    ) -> Result<(), Error> {
        // Spend the operation's budget even if authorize itself returns a transient failure.
        if refreshed.swap(true, Ordering::Relaxed) {
            return Err(Error::api_status(
                401,
                "request remained unauthorized after re-authorizing",
            ));
        }
        let tries = self.policy.api_tries.max(1);
        let wait_budget = self
            .timeout_api
            .saturating_mul(tries)
            .saturating_add(self.policy.cap.saturating_mul(tries.saturating_sub(1)));
        let result = tokio::time::timeout(
            wait_budget,
            attempt.cell.get_or_init(|| async {
                if attempt.stalled.load(Ordering::Acquire) {
                    return Err(Error::new(
                        crate::ErrorKind::RefreshStalled,
                        "authorization wait timed out",
                    ));
                }
                let _guard = self.refresh_lock.lock().await;
                if !Arc::ptr_eq(&self.current().1, &attempt) {
                    return Ok(());
                }
                let result = self.refresh_session(request_session, &attempt).await;
                if result.is_err() {
                    // Existing request snapshots retain this failed attempt. New requests
                    // may try again even though the session itself has not changed.
                    let mut state = self.session.write().unwrap_or_else(|e| e.into_inner());
                    if Arc::ptr_eq(&state.session, request_session)
                        && Arc::ptr_eq(&state.generation, &attempt)
                    {
                        state.generation = Arc::default();
                    }
                }
                result
            }),
        )
        .await;
        let result = match result {
            Ok(result) => result,
            Err(_) => {
                attempt.stalled.store(true, Ordering::Release);
                let mut state = self.session.write().unwrap_or_else(|e| e.into_inner());
                if Arc::ptr_eq(&state.session, request_session)
                    && Arc::ptr_eq(&state.generation, &attempt)
                {
                    state.generation = Arc::default();
                }
                return Err(Error::new(
                    crate::ErrorKind::RefreshStalled,
                    "authorization wait timed out",
                ));
            }
        };
        if attempt.stalled.load(Ordering::Acquire) {
            return Err(Error::new(
                crate::ErrorKind::RefreshStalled,
                "authorization wait timed out",
            ));
        }
        result.as_ref().copied().or_else(|error| {
            if Arc::ptr_eq(request_session, &self.current().0) {
                Err(error.shared_refresh_failure())
            } else {
                Ok(())
            }
        })
    }

    async fn refresh_session(
        &self,
        request_session: &Arc<AuthSession>,
        attempt: &Arc<RefreshAttempt>,
    ) -> Result<(), Error> {
        // Clear stale credentials before reauthorizing. The worker keeps an in-flight
        // clear ahead of every later save even if this waiter times out.
        let (cleared, finished) = tokio::sync::oneshot::channel();
        self.queue_persistence(PersistenceJob::Clear {
            key_id: self.credentials.key_id.as_str().to_owned(),
            completed: cleared,
        })?;
        let _ = finished.await;
        let session = do_authorize(
            &self.transport,
            &self.credentials,
            &self.api_base,
            &self.user_agent,
            self.host_policy,
            &self.policy,
        )
        .await?;
        let snapshot = to_stored(&self.credentials, &session);
        let (completed, finished) = tokio::sync::oneshot::channel();
        {
            let mut state = self.session.write().unwrap_or_else(|e| e.into_inner());
            if !Arc::ptr_eq(&state.session, request_session)
                || !Arc::ptr_eq(&state.generation, attempt)
                || attempt.stalled.load(Ordering::Acquire)
            {
                return Ok(());
            }
            state.session = Arc::new(session);
            state.generation = Arc::default();
            self.queue_persistence(PersistenceJob::Save {
                snapshot: Box::new(snapshot),
                completed,
            })?;
        }
        let _ = finished.await;
        Ok(())
    }

    fn queue_persistence(&self, job: PersistenceJob) -> Result<(), Error> {
        let mut tx = self
            .persistence_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Err(error) = tx.send(job) {
            // The runtime that constructed this client may have shut down. Install a
            // worker on the current runtime, then retry the unsent job.
            *tx = spawn_persistence_worker(self.store.clone(), self.persistence_warnings.clone());
            tx.send(error.0).map_err(|_| {
                Error::new(
                    crate::ErrorKind::SessionStore,
                    "session store worker unavailable",
                )
            })?;
        }
        Ok(())
    }

    /// Builds an authorized `POST` to `{api_url}/b2api/v4/{endpoint}` with the token header marked
    /// sensitive (R5).
    fn build_api_request(
        &self,
        version: u8,
        endpoint: &str,
        session: &AuthSession,
        body: Bytes,
        method: Method,
    ) -> Result<Request<Bytes>, Error> {
        let url = format!(
            "{}/b2api/v{version}/{endpoint}",
            session.api_url.trim_end_matches('/')
        );
        let mut token = HeaderValue::from_str(session.token()).map_err(|_| {
            Error::invalid_config("authorization token is not a valid header value")
        })?;
        token.set_sensitive(true);
        Request::builder()
            .method(method)
            .uri(url)
            .header(header::AUTHORIZATION, token)
            .header(header::USER_AGENT, self.user_agent.as_str())
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .map_err(|e| Error::invalid_config(format!("building request: {e}")))
    }
}

/// Performs `b2_authorize_account` and validates the endpoints it returns (R1, R6).
async fn do_authorize(
    transport: &Arc<dyn HttpTransport>,
    credentials: &Credentials,
    api_base: &str,
    user_agent: &str,
    host_policy: HostPolicy,
    policy: &RetryPolicy,
) -> Result<AuthSession, Error> {
    let url = format!(
        "{}/b2api/v4/b2_authorize_account",
        api_base.trim_end_matches('/')
    );
    let basic = format!(
        "Basic {}",
        base64_encode(
            format!(
                "{}:{}",
                credentials.key_id.as_str(),
                credentials.key.expose()
            )
            .as_bytes()
        )
    );
    let mut auth = HeaderValue::from_str(&basic)
        .map_err(|_| Error::invalid_config("credentials are not a valid header value"))?;
    auth.set_sensitive(true);
    let request = Request::builder()
        .method(Method::GET)
        .uri(url)
        .header(header::AUTHORIZATION, auth)
        .header(header::USER_AGENT, user_agent)
        .body(Bytes::new())
        .map_err(|e| Error::invalid_config(format!("building authorize request: {e}")))?;

    static AUTHORIZE_SEED: AtomicU64 = AtomicU64::new(0);
    let response = retry::run(
        policy,
        &TokioSleeper,
        CallClass::Api,
        retry::Idempotency::Idempotent,
        AUTHORIZE_SEED.fetch_add(1, Ordering::Relaxed),
        |_| async {
            let mut response = transport.execute(request.clone()).await?;
            if response.status().is_success() {
                Ok(response)
            } else {
                Err(Error::from_authorize_response(
                    &mut response,
                    request.headers(),
                    credentials.key.expose(),
                ))
            }
        },
    )
    .await?;
    let parsed: AuthorizeAccountResponse = serde_json::from_slice(response.body())
        .map_err(|e| Error::serialization(format!("parsing authorize response: {e}")))?;
    session_from_response(parsed, host_policy)
}

fn store_error(error: SessionStoreError) -> Error {
    Error::new(crate::ErrorKind::SessionStore, "session persistence failed")
        .with_source(Box::new(error))
}
async fn save_store(store: Arc<dyn SessionStore>, session: StoredSession) -> Result<(), Error> {
    tokio::task::spawn_blocking(move || store.save(&session))
        .await
        .map_err(|_| Error::new(crate::ErrorKind::SessionStore, "session store task failed"))?
        .map_err(store_error)
}

/// Builds and validates an [`AuthSession`] from a fresh authorize response.
fn session_from_response(
    response: AuthorizeAccountResponse,
    host_policy: HostPolicy,
) -> Result<AuthSession, Error> {
    let storage = response.api_info.storage_api;
    host::validate(&storage.api_url, host_policy)?;
    host::validate(&storage.download_url, host_policy)
        .map_err(|_| Error::invalid_url_host("invalid download host"))?;
    host::validate(&storage.s3_api_url, host_policy)
        .map_err(|_| Error::invalid_url_host("invalid S3 host"))?;
    Ok(AuthSession::new(
        response.account_id,
        response.authorization_token,
        storage.api_url,
        storage.download_url,
        storage.s3_api_url,
        storage.recommended_part_size,
        storage.absolute_minimum_part_size,
        storage.allowed,
        response.application_key_expiration_timestamp,
    ))
}

/// Rebuilds an [`AuthSession`] from a cached document, re-validating its URLs (R6, R8).
fn session_from_stored(
    stored: StoredSession,
    host_policy: HostPolicy,
) -> Result<AuthSession, Error> {
    if stored.application_key_id.is_empty()
        || stored.authorization_token.is_empty()
        || HeaderValue::from_str(&stored.authorization_token).is_err()
        || stored.recommended_part_size == 0
        || stored.absolute_minimum_part_size == 0
    {
        return Err(Error::invalid_config("incomplete stored session"));
    }
    host::validate(&stored.s3_api_url, host_policy)
        .map_err(|_| Error::invalid_url_host("invalid S3 host"))?;
    host::validate(&stored.api_url, host_policy)?;
    host::validate(&stored.download_url, host_policy)
        .map_err(|_| Error::invalid_url_host("invalid download host"))?;
    Ok(AuthSession::new(
        stored.account_id,
        stored.authorization_token,
        stored.api_url,
        stored.download_url,
        stored.s3_api_url,
        stored.recommended_part_size,
        stored.absolute_minimum_part_size,
        stored.allowed,
        stored.application_key_expiration_timestamp,
    ))
}

/// Fingerprints the secret without storing the application key itself.
fn application_key_hash(key: &Secret<String>) -> String {
    format!("{:x}", sha2::Sha256::digest(key.expose().as_bytes()))
}

/// Snapshots a live session into a persistable document (never the application key, R8).
fn to_stored(credentials: &Credentials, session: &AuthSession) -> StoredSession {
    StoredSession {
        application_key_id: credentials.key_id.as_str().to_string(),
        application_key_hash: Some(application_key_hash(&credentials.key)),
        account_id: session.account_id.clone(),
        authorization_token: session.token().to_string(),
        api_url: session.api_url.clone(),
        download_url: session.download_url.clone(),
        s3_api_url: session.s3_api_url.clone(),
        recommended_part_size: session.recommended_part_size,
        absolute_minimum_part_size: session.absolute_minimum_part_size,
        allowed: session.allowed.clone(),
        application_key_expiration_timestamp: session.application_key_expiration_timestamp,
    }
}

/// Only an expired or invalid account token warrants reauthorization.
fn should_reauth(response: &Response<Bytes>) -> bool {
    matches!(
        b2_code(response.body()).as_deref(),
        Some("expired_auth_token" | "bad_auth_token")
    )
}

/// Extracts the B2 error code from a response body, if present and parseable.
fn b2_code(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<ErrorBody>(body).ok()?.code
}

/// Resolves the transport: a caller-injected one, else the default `reqwest` backend.
fn resolve_transport(
    injected: Option<Arc<dyn HttpTransport>>,
    host_policy: HostPolicy,
    connect_timeout: Option<Duration>,
    timeout_api: Option<Duration>,
    timeout_transfer: Option<Duration>,
) -> Result<Arc<dyn HttpTransport>, Error> {
    if let Some(transport) = injected {
        return Ok(transport);
    }
    #[cfg(feature = "reqwest-backend")]
    {
        let mut builder = ReqwestTransport::builder().host_policy(host_policy);
        if let Some(timeout) = connect_timeout {
            builder = builder.connect_timeout(timeout);
        }
        if let Some(timeout) = timeout_api {
            builder = builder.timeout_api(timeout);
        }
        if let Some(timeout) = timeout_transfer {
            builder = builder.timeout_transfer(timeout);
        }
        Ok(Arc::new(builder.build()?) as Arc<dyn HttpTransport>)
    }
    #[cfg(not(feature = "reqwest-backend"))]
    {
        let _ = (host_policy, connect_timeout, timeout_api, timeout_transfer);
        Err(Error::invalid_config(
            "no transport available: enable the `reqwest-backend` feature or inject one",
        ))
    }
}

/// Standard base64 (RFC 4648) with padding. A few lines, so no dependency is pulled in for it.
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;

#[cfg(test)]
mod operation_tests {
    use super::*;
    use crate::transport::{BoxFuture, ScriptedFailure, Simulator, TransportError};

    const EXPIRED: &str = "expired_auth_token";
    const ENDPOINT: &str = "b2_list_buckets";

    async fn scripted_client(sim: &Simulator) -> Client {
        Client::new(
            "test-id",
            "test-key",
            ClientOptions::new()
                .with_transport(Arc::new(sim.clone()))
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap()
    }

    fn interrupted_refresh(endpoint: &str) -> Simulator {
        Simulator::new().with_failures(vec![
            ScriptedFailure::new(endpoint, 1, 401, EXPIRED, "expired"),
            ScriptedFailure::new(endpoint, 2, 503, "service_unavailable", "busy"),
            ScriptedFailure::new(endpoint, 3, 401, EXPIRED, "expired"),
        ])
    }

    fn assert_single_refresh<T>(sim: &Simulator, result: Result<T, Error>) {
        assert_eq!(
            sim.calls()["b2_authorize_account"] - 1,
            1,
            "exactly one reauthorization after client construction"
        );
        let error = result.err().expect("the second eligible 401 must surface");
        assert_eq!(error.kind(), crate::ErrorKind::Api);
        assert_eq!(error.status(), Some(401));
        assert_eq!(
            error.message(),
            "request remained unauthorized after re-authorizing"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn api_post_refresh_budget_survives_transient_retry() {
        let sim = interrupted_refresh(ENDPOINT);
        let client = scripted_client(&sim).await;
        let result = client.send_api(ENDPOINT, Bytes::from_static(b"{}")).await;
        assert_single_refresh(&sim, result);
        assert_eq!(sim.calls()[ENDPOINT], 3);
    }

    #[tokio::test(start_paused = true)]
    async fn api_post_transient_authorize_retries_share_the_refresh_budget() {
        let sim = Simulator::new().with_failures(vec![
            ScriptedFailure::new(ENDPOINT, 1, 401, EXPIRED, "expired"),
            ScriptedFailure::new(
                "b2_authorize_account",
                2,
                503,
                "service_unavailable",
                "busy",
            ),
            ScriptedFailure::new(ENDPOINT, 2, 401, EXPIRED, "expired"),
        ]);
        let client = scripted_client(&sim).await;
        let result = client.send_api(ENDPOINT, Bytes::from_static(b"{}")).await;
        assert_eq!(result.unwrap_err().status(), Some(401));
        assert_eq!(sim.calls()["b2_authorize_account"], 3);
        assert_eq!(sim.calls()[ENDPOINT], 2);
    }

    #[cfg(feature = "unstable-data-plane")]
    #[tokio::test(start_paused = true)]
    async fn api_get_refresh_budget_survives_transient_retry() {
        let endpoint = "b2_get_bucket_notification_rules";
        let sim = interrupted_refresh(endpoint);
        let client = scripted_client(&sim).await;
        let result = client.get_api(endpoint).await;
        assert_single_refresh(&sim, result);
        assert_eq!(sim.calls()[endpoint], 3);
    }

    #[cfg(feature = "unstable-data-plane")]
    #[tokio::test(start_paused = true)]
    async fn streaming_download_refresh_budget_survives_transient_retry() {
        let endpoint = "b2_download_file_by_name";
        let sim = interrupted_refresh(endpoint);
        let client = scripted_client(&sim).await;
        let (result, attempts) = client
            .download_with_retry("/file/test-bucket/test-file", None, 3, None)
            .await;
        assert_single_refresh(&sim, result);
        assert_eq!(sim.calls()[endpoint], 3);
        assert_eq!(attempts, 2);
    }

    #[derive(Debug)]
    struct EchoRequestCredentials(StatusCode);

    impl HttpTransport for EchoRequestCredentials {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if request.uri().path().ends_with("/b2_authorize_account") {
                Response::new(Bytes::from_static(include_bytes!(
                    "transport/fixtures/authorize_account_master.json"
                )))
            } else {
                let token = request.headers()[header::AUTHORIZATION].to_str().unwrap();
                let request_body: serde_json::Value =
                    serde_json::from_slice(request.body()).unwrap();
                let signing_secret = request_body["signingSecret"].as_str().unwrap();
                let (code, request_id) = if self.0 == StatusCode::BAD_REQUEST {
                    (token, signing_secret)
                } else {
                    ("service_unavailable", "safe-request-id")
                };
                let body = serde_json::json!({
                    "code": code,
                    "message": format!("request rejected {token} {signing_secret} please retry"),
                });
                Response::builder()
                    .status(self.0)
                    .header("x-bz-request-id", request_id)
                    .header(header::RETRY_AFTER, "2")
                    .body(Bytes::from(body.to_string()))
                    .unwrap()
            };
            Box::pin(std::future::ready(Ok(response)))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn api_errors_redact_sent_credentials() {
        let signing_secret = "test-signing-canary";
        for status in [StatusCode::SERVICE_UNAVAILABLE, StatusCode::BAD_REQUEST] {
            let client = Client::new(
                "test-id",
                "test-key",
                ClientOptions::new().with_transport(Arc::new(EchoRequestCredentials(status))),
            )
            .await
            .unwrap();
            let request_body = serde_json::json!({"signingSecret": signing_secret});
            let result = client
                .send_api(ENDPOINT, Bytes::from(request_body.to_string()))
                .await;
            let e = if status == StatusCode::BAD_REQUEST {
                Error::from_api_response(&result.expect("permanent responses remain available"))
            } else {
                result.expect_err("transient retries are exhausted")
            };

            let (session, _) = client.inner.current();
            let printable = format!("{e} {e:?}");
            assert!(
                !printable.contains(session.token()),
                "account credential in diagnostic"
            );
            assert!(
                !printable.contains(signing_secret),
                "body credential in diagnostic"
            );
            assert_eq!(e.status(), Some(status.as_u16()));
            assert_eq!(e.retry_after(), Some(std::time::Duration::from_secs(2)));
            assert_eq!(
                e.message(),
                "request rejected [REDACTED] [REDACTED] please retry"
            );
            if status == StatusCode::BAD_REQUEST {
                assert_eq!(e.b2_code(), None);
                assert_eq!(e.request_id(), None);
            } else {
                assert_eq!(e.b2_code(), Some("service_unavailable"));
                assert_eq!(e.request_id(), Some("safe-request-id"));
            }
        }
    }

    /// The streaming download error path must redact the sent authorization token by value,
    /// matching the buffered API path. Regression guard for the streaming/buffered parity gap.
    #[cfg(feature = "unstable-data-plane")]
    #[derive(Debug)]
    struct EchoStreamingCredentials;

    #[cfg(feature = "unstable-data-plane")]
    impl HttpTransport for EchoStreamingCredentials {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            assert!(request.uri().path().ends_with("/b2_authorize_account"));
            Box::pin(std::future::ready(Ok(Response::new(Bytes::from_static(
                include_bytes!("transport/fixtures/authorize_account_master.json"),
            )))))
        }

        fn execute_stream(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<crate::transport::ResponseBody>, TransportError>>
        {
            let token = request.headers()[header::AUTHORIZATION]
                .to_str()
                .unwrap()
                .to_owned();
            let body = serde_json::json!({
                "code": "service_unavailable",
                "message": format!("download rejected {token} please retry"),
            })
            .to_string();
            let stream: crate::transport::ResponseBody = Box::pin(futures_util::stream::once(
                async move { Ok(Bytes::from(body)) },
            ));
            let response = Response::builder()
                .status(StatusCode::SERVICE_UNAVAILABLE)
                .header(header::RETRY_AFTER, "2")
                .body(stream)
                .unwrap();
            Box::pin(std::future::ready(Ok(response)))
        }
    }

    #[cfg(feature = "unstable-data-plane")]
    #[tokio::test(start_paused = true)]
    async fn streaming_download_errors_redact_sent_credentials() {
        let client = Client::new(
            "test-id",
            "test-key",
            ClientOptions::new().with_transport(Arc::new(EchoStreamingCredentials)),
        )
        .await
        .unwrap();
        let (result, _attempts) = client
            .download_with_retry("/file/test-bucket/test-file", None, 3, None)
            .await;
        let e = match result {
            Ok(_) => panic!("transient retries are exhausted"),
            Err(e) => e,
        };

        let (session, _) = client.inner.current();
        let printable = format!("{e} {e:?}");
        assert!(
            !printable.contains(session.token()),
            "account credential leaked in streaming download diagnostic"
        );
        assert_eq!(e.status(), Some(503));
        assert_eq!(e.message(), "download rejected [REDACTED] please retry");
    }
}
