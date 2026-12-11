//! Offline in-memory B2 backend implementing [`HttpTransport`].
//!
//! Answers a subset of `/b2api/v4/` and v3 key creation from in-memory state. Not for production use.
//!
//! [`Simulator::new`] accepts any non-empty HTTP Basic credentials; [`Simulator::with_credentials`]
//! checks the exact base64 `keyId:key` pair. Application-key capabilities, cryptographic encryption,
//! replication, CORS and lifecycle are stored or ignored,
//! never enforced. Upload-time retention, legal holds, updates and protected deletion are modeled
//! per version. Retention updates enforce transition rules. SSE-B2 mode and algorithm metadata and customer-key
//! checksums are validated and bucket defaults are inherited, but data is not encrypted.
//! Synthetic download grants enforce bucket, prefix and expiry without real cryptographic signatures.
//! Notification rules are stored and validated; webhooks are never delivered.
//! Account, whole-file upload and part-upload endpoints require distinct simulator token kinds.
//! Passing tests do not prove real B2 behavior.
//!
//! URLs it issues point at `http://b2sim.invalid`, so a real client needs the `danger_` host
//! allowlist override from `foundation/transport-auth`.

// Handlers short-circuit with a ready `Response` via `?`; boxing it would only add noise in a test backend.
#![allow(clippy::result_large_err)]

use super::{BoxFuture, HttpTransport, ResponseBody, TransportError};
use crate::codec;
use crate::types::bucket::{Bucket, ReadAuthorized};
use crate::types::file_wire::FileVersion;
use crate::types::{
    AccountId, B2TimestampMillis, BucketId, BucketType, ContentSha1, Encryption,
    EncryptionAlgorithm, FileAction, FileId, Sha1Digest,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use http::{HeaderValue, Method, Request, Response, StatusCode, header};
use md5::Md5;
use secrecy::{ExposeSecret, SecretBox, SecretString};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use zeroize::Zeroizing;

const ORIGIN: &str = "http://b2sim.invalid";
const TOKEN: &str = "simulator-token";
const UPLOAD_TOKEN: &str = "simulator-upload-token";
const PART_TOKEN: &str = "simulator-part-token";
const ACCOUNT_ID: &str = "0123456789ab";
const MIN_PART: usize = 5_000_000;
const MAX_PARTS: u32 = 10_000;
const AUTHORIZE_TEMPLATE: &str = include_str!("fixtures/authorize_account_master.json");

type Reply = Response<Bytes>;
type Handled = Result<Reply, Reply>;

/// A scripted failure that replaces the normal response on the `nth` (1-based) call to `endpoint`.
#[derive(Debug, Clone)]
pub struct ScriptedFailure {
    /// Endpoint name, e.g. `b2_list_buckets`, `b2_upload_file`, `b2_download_file_by_name`.
    pub endpoint: String,
    /// Which call to this endpoint fails (1-based).
    pub nth: u64,
    /// HTTP status to return.
    pub status: u16,
    /// B2-shaped JSON error body to return.
    pub body: String,
}

impl ScriptedFailure {
    /// Fails the `nth` call to `endpoint` with `status` and a B2-shaped error body.
    pub fn new(endpoint: &str, nth: u64, status: u16, code: &str, message: &str) -> Self {
        let body = json!({"status": status, "code": code, "message": message}).to_string();
        Self {
            endpoint: endpoint.into(),
            nth,
            status,
            body,
        }
    }
}

#[derive(Debug, Clone)]
struct StoredFile {
    customer_key_fingerprint: Option<CustomerFingerprint>,
    version: FileVersion,
    data: Bytes,
    seq: u64,
}

#[derive(Debug)]
struct LargeFile {
    customer_key_fingerprint: Option<CustomerFingerprint>,
    bucket_id: String,
    file_name: String,
    content_type: String,
    file_info: BTreeMap<String, String>,
    encryption: Option<Encryption>,
    file_retention: Option<Box<crate::types::bucket::ReadAuthorized>>,
    legal_hold: Option<Box<crate::types::bucket::ReadAuthorized>>,
    upload_timestamp: B2TimestampMillis,
    started_seq: u64,
    parts: BTreeMap<u32, (Bytes, String, B2TimestampMillis)>,
}

// The simulator retains only a redacted, zeroizing fingerprint; it never stores the key itself.
#[derive(Debug, Clone)]
struct CustomerFingerprint(Arc<SecretBox<[u8; 20]>>);

fn customer_fingerprint(
    algorithm: Option<&str>,
    key: Option<&str>,
    checksum: Option<&str>,
) -> Result<Option<CustomerFingerprint>, Reply> {
    if algorithm.is_none() && key.is_none() && checksum.is_none() {
        return Ok(None);
    }
    if algorithm != Some("AES256") {
        return Err(bad_request("invalid customer encryption algorithm"));
    }
    let raw = Zeroizing::new(
        STANDARD
            .decode(key.unwrap_or_default())
            .map_err(|_| bad_request("invalid customer encryption key"))?,
    );
    if raw.len() != 32 {
        return Err(bad_request("invalid customer encryption key"));
    }
    let supplied = Zeroizing::new(
        STANDARD
            .decode(checksum.unwrap_or_default())
            .map_err(|_| bad_request("invalid customer encryption checksum"))?,
    );
    let calculated = Zeroizing::new(Md5::digest(raw.as_slice()).to_vec());
    if supplied.as_slice() != calculated.as_slice() {
        return Err(bad_request("invalid customer encryption checksum"));
    }
    let digest = Zeroizing::new(<[u8; 20]>::from(Sha1::digest(raw.as_slice())));
    Ok(Some(CustomerFingerprint(Arc::new(SecretBox::new(
        Box::new(*digest),
    )))))
}

fn customer_headers(req: &Request<Bytes>) -> Result<Option<CustomerFingerprint>, Reply> {
    customer_fingerprint(
        header_str(req, "x-bz-server-side-encryption-customer-algorithm"),
        header_str(req, "x-bz-server-side-encryption-customer-key"),
        header_str(req, "x-bz-server-side-encryption-customer-key-md5"),
    )
}

fn require_customer_key(
    expected: &Option<CustomerFingerprint>,
    req: &Request<Bytes>,
) -> Result<(), Reply> {
    if let Some(expected) = expected {
        let supplied = customer_headers(req)?;
        if supplied
            .as_ref()
            .is_none_or(|value| value.0.expose_secret() != expected.0.expose_secret())
        {
            return Err(err(
                403,
                "access_denied",
                "Customer encryption key does not match",
            ));
        }
    }
    Ok(())
}

#[derive(Debug)]
struct DownloadGrant {
    bucket_id: String,
    prefix: String,
    disposition: Option<String>,
    expires: std::time::Instant,
}

#[derive(Debug, Default)]
struct State {
    next: u64,
    expected_basic: Option<SecretString>,
    buckets: Vec<Bucket>,
    keys: BTreeMap<String, Value>,
    revoked_keys: BTreeMap<String, Value>,
    download_grants: HashMap<String, DownloadGrant>,
    notification_rules: HashMap<String, Vec<Value>>,
    #[cfg(test)]
    test_now: Option<std::time::Instant>,
    files: HashMap<String, Vec<StoredFile>>,
    large: HashMap<String, LargeFile>,
    issued_large_ids: HashSet<String>,
    calls: BTreeMap<String, u64>,
    failures: Vec<ScriptedFailure>,
}

impl State {
    fn now(&self) -> std::time::Instant {
        #[cfg(test)]
        if let Some(now) = self.test_now {
            return now;
        }
        std::time::Instant::now()
    }
    #[cfg(test)]
    fn set_now(&mut self, now: std::time::Instant) {
        self.test_now = Some(now);
    }

    fn bump(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn bucket_by_id(&self, id: &str) -> Option<usize> {
        self.buckets.iter().position(|b| b.bucket_id.as_str() == id)
    }

    fn new_bucket(&self, name: &str, bucket_type: BucketType) -> Bucket {
        let id = format!("bkt{:021}", self.next + 1);
        Bucket {
            account_id: AccountId::new(ACCOUNT_ID).unwrap(),
            bucket_id: BucketId::new(id).unwrap(),
            bucket_name: name.into(),
            bucket_type,
            bucket_info: BTreeMap::new(),
            cors_rules: vec![],
            lifecycle_rules: vec![],
            revision: 1,
            default_server_side_encryption: None,
            file_lock_configuration: Some(crate::types::bucket::ReadAuthorized {
                is_client_authorized_to_read: true,
                value: Some(
                    json!({"isFileLockEnabled":false,"defaultRetention":{"mode":null,"period":null}}),
                ),
            }),
            replication_configuration: None,
            #[cfg(feature = "unstable-data-plane")]
            bound_ref: None,
        }
    }

    fn register_bucket(&mut self, bucket: Bucket) {
        self.bump();
        self.buckets.push(bucket);
    }

    fn find_file(&self, file_id: &str) -> Option<&StoredFile> {
        self.files
            .values()
            .flatten()
            .find(|f| f.version.file_id.as_str() == file_id)
    }
}

/// The offline test transport. Cheap to clone; clones share state.
#[derive(Clone, Default)]
pub struct Simulator {
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for Simulator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Simulator").finish_non_exhaustive()
    }
}

impl Simulator {
    /// Creates an empty simulator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a simulator that accepts only the configured application key ID and key.
    /// Unlike [`Self::new`], authorization requires an exact HTTP Basic credential match.
    pub fn with_credentials(key_id: &str, key: &str) -> Self {
        let simulator = Self::new();
        let pair = Zeroizing::new(format!("{key_id}:{key}"));
        simulator.lock().expected_basic =
            Some(SecretString::from(STANDARD.encode(pair.as_bytes())));
        simulator
    }

    /// Installs scripted failures (see [`ScriptedFailure`]).
    pub fn with_failures(self, failures: Vec<ScriptedFailure>) -> Self {
        self.lock().failures = failures;
        self
    }

    /// Creates the bucket if absent (idempotent by name) and returns its id.
    pub fn seed(&self, bucket_name: &str) -> BucketId {
        let mut st = self.lock();
        if let Some(b) = st.buckets.iter().find(|b| b.bucket_name == bucket_name) {
            return b.bucket_id.clone();
        }
        let bucket = st.new_bucket(bucket_name, BucketType::AllPrivate);
        let id = bucket.bucket_id.clone();
        st.register_bucket(bucket);
        id
    }

    /// Bucket names, sorted.
    pub fn buckets(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .lock()
            .buckets
            .iter()
            .map(|b| b.bucket_name.clone())
            .collect();
        names.sort();
        names
    }

    /// Snapshot of request counts by endpoint name (every request is counted, including rejected
    /// and unsupported ones).
    pub fn calls(&self) -> BTreeMap<String, u64> {
        self.lock().calls.clone()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn handle(&self, req: &Request<Bytes>) -> Reply {
        let path = req.uri().path();
        let op = operation_name(path);
        let mut st = self.lock();
        let count = {
            let c = st.calls.entry(op.clone()).or_insert(0);
            *c += 1;
            *c
        };
        if let Some(f) = st
            .failures
            .iter()
            .find(|f| f.endpoint == op && f.nth == count)
        {
            return respond(f.status, "application/json", f.body.clone().into());
        }
        dispatch(&mut st, &op, req).unwrap_or_else(|r| r)
    }
}

async fn buffer_simulated_upload(
    mut stream: crate::transport::RequestBody,
    limit: usize,
) -> Result<Bytes, TransportError> {
    use futures_util::StreamExt;
    let mut body = bytes::BytesMut::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| TransportError::new("simulator upload body failed"))?;
        if chunk.len() > limit.saturating_sub(body.len()) {
            return Err(TransportError::new("simulator upload exceeds memory limit"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body.freeze())
}

impl HttpTransport for Simulator {
    fn execute_upload(
        &self,
        request: Request<crate::transport::RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async move {
            // This offline backend stores file contents in memory; cap its fixture data.
            const MAX_SIMULATED_UPLOAD: usize = 256 * 1024 * 1024;
            let (parts, stream) = request.into_parts();
            let body = buffer_simulated_upload(stream, MAX_SIMULATED_UPLOAD).await?;
            Ok(self.handle(&Request::from_parts(parts, body)))
        })
    }

    fn execute_stream(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
        let response = self.handle(&request);
        let (parts, body) = response.into_parts();
        let stream: ResponseBody = Box::pin(futures_util::stream::once(async move { Ok(body) }));
        Box::pin(async move { Ok(Response::from_parts(parts, stream)) })
    }

    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        // The body is already buffered, and the lock is taken and dropped inside the synchronous
        // handler, so no guard is ever held across an await.
        let reply = self.handle(&request);
        Box::pin(std::future::ready(Ok(reply)))
    }
}

/// Maps a request path to the endpoint name used for counting and scripting.
fn operation_name(path: &str) -> String {
    if path.starts_with("/upload/file/") {
        "b2_upload_file".into()
    } else if path.starts_with("/upload/part/") {
        "b2_upload_part".into()
    } else if path.starts_with("/file/") {
        "b2_download_file_by_name".into()
    } else if path == "/b2api/v3/b2_create_key" {
        "b2_create_key".into()
    } else if let Some(op) = path.strip_prefix("/b2api/v4/") {
        op.trim_end_matches('/').into()
    } else {
        format!("not_found:{path}")
    }
}

fn respond(status: u16, content_type: &str, body: Bytes) -> Reply {
    let mut r = Response::new(body);
    *r.status_mut() = StatusCode::from_u16(status).unwrap();
    match HeaderValue::from_str(content_type) {
        Ok(value) => {
            r.headers_mut().insert(header::CONTENT_TYPE, value);
        }
        Err(_) => return bad_request("invalid content type"),
    }
    r
}

fn ok_json(value: &impl serde::Serialize) -> Handled {
    Ok(respond(
        200,
        "application/json",
        serde_json::to_vec(value).unwrap().into(),
    ))
}

fn err(status: u16, code: &str, message: impl Into<String>) -> Reply {
    respond(
        status,
        "application/json",
        json!({"status":status,"code":code,"message":message.into()})
            .to_string()
            .into(),
    )
}

fn encryption_wire(encryption: &Encryption) -> Value {
    match encryption {
        Encryption::None => json!({"mode":"none","algorithm":null}),
        Encryption::SseB2(_) => json!({"mode":"SSE-B2","algorithm":"AES256"}),
        Encryption::SseC(_) => json!({"mode":"SSE-C","algorithm":"AES256"}),
        Encryption::Unknown(mode) => json!({"mode":mode,"algorithm":null}),
    }
}

fn readable_wire(setting: &ReadAuthorized) -> Value {
    json!({"isClientAuthorizedToRead":setting.is_client_authorized_to_read,"value":setting.value})
}

fn bucket_wire(bucket: &Bucket) -> Value {
    let mut wire = json!({
        "accountId":bucket.account_id.as_str(),
        "bucketId":bucket.bucket_id.as_str(),
        "bucketName":bucket.bucket_name,
        "bucketType":bucket.bucket_type.as_str(),
        "bucketInfo":bucket.bucket_info,
        "corsRules":bucket.cors_rules,
        "lifecycleRules":bucket.lifecycle_rules,
        "revision":bucket.revision,
    });
    if let Some(value) = &bucket.default_server_side_encryption {
        wire["defaultServerSideEncryption"] =
            json!({"isClientAuthorizedToRead":true,"value":encryption_wire(value)});
    }
    if let Some(value) = &bucket.file_lock_configuration {
        wire["fileLockConfiguration"] = readable_wire(value);
    }
    if let Some(value) = &bucket.replication_configuration {
        wire["replicationConfiguration"] = readable_wire(value);
    }
    wire
}

fn file_wire(version: &FileVersion) -> Value {
    let mut wire = json!({
        "accountId":version.account_id.as_str(),
        "action":version.action.as_str(),
        "bucketId":version.bucket_id.as_str(),
        "contentLength":version.content_length,
        "contentMd5":version.content_md5,
        "contentSha1":version.content_sha1.to_string(),
        "contentType":version.content_type,
        "fileId":version.file_id.as_str(),
        "fileInfo":version.file_info,
        "fileName":version.file_name,
        "uploadTimestamp":version.upload_timestamp.0,
    });
    if let Some(value) = &version.server_side_encryption {
        wire["serverSideEncryption"] = encryption_wire(value);
    }
    if let Some(value) = &version.file_retention {
        wire["fileRetention"] = readable_wire(value);
    }
    if let Some(value) = &version.legal_hold {
        wire["legalHold"] = readable_wire(value);
    }
    wire
}

fn bad_request(message: impl Into<String>) -> Reply {
    err(400, "bad_request", message)
}

fn header_str<'a>(req: &'a Request<Bytes>, name: &str) -> Option<&'a str> {
    req.headers().get(name).and_then(|v| v.to_str().ok())
}

fn hex_sha1(data: &[u8]) -> String {
    Sha1Digest(Sha1::digest(data).into()).to_string()
}

fn dispatch(st: &mut State, op: &str, req: &Request<Bytes>) -> Handled {
    let path = req.uri().path();
    if op.starts_with("not_found:") {
        return Err(err(404, "not_found", format!("no such path {path}")));
    }
    if op == "b2_authorize_account" {
        if req.method() != Method::GET {
            return Err(err(405, "method_not_allowed", "GET required"));
        }
        let basic = header_str(req, "authorization")
            .and_then(|v| v.strip_prefix("Basic "))
            .is_some_and(|c| {
                st.expected_basic.as_ref().map_or_else(
                    || !c.trim().is_empty(),
                    |expected| c == expected.expose_secret(),
                )
            });
        if !basic {
            return Err(err(401, "unauthorized", "HTTP Basic credentials required"));
        }
        return authorize();
    }
    let required_token = match op {
        "b2_upload_file" => UPLOAD_TOKEN,
        "b2_upload_part" => PART_TOKEN,
        _ => TOKEN,
    };
    if header_str(req, "authorization") != Some(required_token) {
        if op == "b2_download_file_by_name" {
            validate_download_grant(st, req)?;
        } else {
            return Err(err(401, "bad_auth_token", "Authorization token is invalid"));
        }
    }
    let valid_method = match op {
        "b2_download_file_by_name" | "b2_download_file_by_id" => {
            req.method() == Method::GET || req.method() == Method::HEAD
        }
        "b2_get_bucket_notification_rules" | "b2_list_unfinished_large_files" | "b2_list_parts" => {
            true
        }
        "b2_create_key"
        | "b2_list_keys"
        | "b2_delete_key"
        | "b2_create_bucket"
        | "b2_list_buckets"
        | "b2_update_bucket"
        | "b2_delete_bucket"
        | "b2_get_download_authorization"
        | "b2_set_bucket_notification_rules"
        | "b2_get_upload_url"
        | "b2_upload_file"
        | "b2_start_large_file"
        | "b2_get_upload_part_url"
        | "b2_upload_part"
        | "b2_finish_large_file"
        | "b2_cancel_large_file"
        | "b2_hide_file"
        | "b2_copy_file"
        | "b2_copy_part"
        | "b2_list_file_names"
        | "b2_list_file_versions"
        | "b2_get_file_info"
        | "b2_update_file_retention"
        | "b2_update_file_legal_hold"
        | "b2_delete_file_version" => req.method() == Method::POST,
        _ => true,
    };
    if !valid_method {
        return Err(err(405, "method_not_allowed", "incorrect HTTP method"));
    }
    match op {
        "b2_create_key" => create_key(st, req),
        "b2_list_keys" => list_keys(st, req),
        "b2_delete_key" => delete_key(st, req),
        "b2_create_bucket" => create_bucket(st, req),
        "b2_list_buckets" => list_buckets(st, req),
        "b2_update_bucket" => update_bucket(st, req),
        "b2_delete_bucket" => delete_bucket(st, req),
        "b2_get_download_authorization" => get_download_authorization(st, req),
        "b2_get_bucket_notification_rules" => get_notification_rules(st, req),
        "b2_set_bucket_notification_rules" => set_notification_rules(st, req),
        "b2_get_upload_url" => get_upload_url(st, req),
        "b2_upload_file" => upload_file(st, req),
        "b2_start_large_file" => start_large_file(st, req),
        "b2_list_unfinished_large_files" => list_unfinished_large_files(st, req),
        "b2_list_parts" => list_parts(st, req),
        "b2_get_upload_part_url" => get_upload_part_url(st, req),
        "b2_upload_part" => upload_part(st, req),
        "b2_finish_large_file" => finish_large_file(st, req),
        "b2_cancel_large_file" => cancel_large_file(st, req),
        "b2_hide_file" => hide_file(st, req),
        "b2_copy_file" => copy_file(st, req),
        "b2_copy_part" => copy_part(st, req),
        "b2_download_file_by_name" => download_by_name(st, req),
        "b2_download_file_by_id" => download_by_id(st, req),
        "b2_list_file_names" => list_files(st, req, false),
        "b2_list_file_versions" => list_files(st, req, true),
        "b2_get_file_info" => get_file_info(st, req),
        "b2_update_file_retention" => update_file_retention(st, req),
        "b2_update_file_legal_hold" => update_file_legal_hold(st, req),
        "b2_delete_file_version" => delete_file_version(st, req),
        other => Err(err(
            501,
            "unsupported_operation",
            format!("the simulator does not model {other}"),
        )),
    }
}

fn authorize() -> Handled {
    let mut response: Value = serde_json::from_str(AUTHORIZE_TEMPLATE).unwrap();
    response["authorizationToken"] = json!(TOKEN);
    let storage = &mut response["apiInfo"]["storageApi"];
    for url in ["apiUrl", "downloadUrl", "s3ApiUrl"] {
        storage[url] = json!(ORIGIN);
    }
    ok_json(&response)
}

fn body_json(req: &Request<Bytes>) -> Result<Value, Reply> {
    serde_json::from_slice(req.body()).map_err(|e| bad_request(format!("invalid JSON body: {e}")))
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str, Reply> {
    v.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| bad_request(format!("missing {name}")))
}

fn bucket_index(st: &State, v: &Value) -> Result<usize, Reply> {
    let id = field(v, "bucketId")?;
    st.bucket_by_id(id)
        .ok_or_else(|| err(400, "bad_bucket_id", format!("Bucket {id} does not exist")))
}

fn create_key(st: &mut State, req: &Request<Bytes>) -> Handled {
    let body = body_json(req)?;
    if field(&body, "accountId")? != ACCOUNT_ID {
        return Err(bad_request(
            "accountId does not match the simulator account",
        ));
    }
    let name = field(&body, "keyName")?;
    if name.is_empty()
        || name.len() > 100
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return Err(bad_request("invalid keyName"));
    }
    let capabilities = body
        .get("capabilities")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_request("capabilities must be an array"))?;
    if !capabilities.iter().all(Value::is_string) {
        return Err(bad_request("capabilities must contain strings"));
    }
    if body.get("bucketId").is_some() && body.get("bucketIds").is_some() {
        return Err(bad_request("bucketId and bucketIds cannot both be set"));
    }
    if (req.uri().path().starts_with("/b2api/v3/") && body.get("bucketIds").is_some())
        || (req.uri().path().starts_with("/b2api/v4/") && body.get("bucketId").is_some())
    {
        return Err(bad_request("bucket scope field does not match API version"));
    }
    let ids: Vec<&str> = if let Some(value) = body.get("bucketIds") {
        let values = value
            .as_array()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| bad_request("bucketIds must be a nonempty array"))?;
        values
            .iter()
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| bad_request("invalid bucketId"))
            })
            .collect::<Result<_, _>>()?
    } else if let Some(id) = body.get("bucketId") {
        vec![
            id.as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| bad_request("invalid bucketId"))?,
        ]
    } else {
        Vec::new()
    };
    let mut unique = std::collections::HashSet::new();
    for id in &ids {
        if !unique.insert(*id) {
            return Err(bad_request("duplicate bucketId"));
        }
        if st.bucket_by_id(id).is_none() {
            return Err(err(400, "bad_bucket_id", "bucket does not exist"));
        }
    }
    let prefix = body.get("namePrefix");
    if prefix.is_some_and(|p| !p.is_string()) {
        return Err(bad_request("namePrefix must be a string"));
    }
    let expiry = if let Some(value) = body.get("validDurationInSeconds") {
        let duration = value
            .as_u64()
            .filter(|v| *v > 0 && *v < 86_400_000)
            .ok_or_else(|| bad_request("invalid key duration"))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| bad_request("invalid system time"))?
            .as_millis();
        Some(
            u64::try_from(now)
                .unwrap_or(u64::MAX)
                .saturating_add(duration * 1000),
        )
    } else {
        None
    };
    let id = format!("key{:021}", st.bump());
    let mut key = json!({"accountId": ACCOUNT_ID, "applicationKeyId": id, "keyName": name, "capabilities": capabilities, "expirationTimestamp": expiry, "namePrefix": prefix});
    if body.get("bucketId").is_some() {
        key["bucketId"] = json!(ids[0]);
    }
    if body.get("bucketIds").is_some() {
        key["bucketIds"] = json!(ids);
    }
    st.keys.insert(id.clone(), key.clone());
    key["applicationKey"] = json!(format!("simulated-secret-{id}"));
    ok_json(&key)
}

fn key_v4(mut key: Value) -> Value {
    if let Some(bucket_id) = key
        .as_object_mut()
        .and_then(|object| object.remove("bucketId"))
    {
        key["bucketIds"] = json!([bucket_id]);
    }
    key
}

fn list_keys(st: &State, req: &Request<Bytes>) -> Handled {
    let body = body_json(req)?;
    if field(&body, "accountId")? != ACCOUNT_ID {
        return Err(bad_request(
            "accountId does not match the simulator account",
        ));
    }
    let limit = match body.get("maxKeyCount") {
        None => 100,
        Some(v) => v
            .as_u64()
            .filter(|v| *v > 0 && *v <= 10_000)
            .ok_or_else(|| bad_request("invalid maxKeyCount"))? as usize,
    };
    let cursor = match body.get("startApplicationKeyId") {
        None => "",
        Some(v) => v
            .as_str()
            .ok_or_else(|| bad_request("invalid startApplicationKeyId"))?,
    };
    let mut items = st
        .keys
        .range(cursor.to_string()..)
        .map(|(_, value)| value.clone());
    let keys: Vec<_> = items.by_ref().take(limit).map(key_v4).collect();
    let next = items.next().map(|key| key["applicationKeyId"].clone());
    ok_json(&json!({"keys":keys, "nextApplicationKeyId":next}))
}

fn delete_key(st: &mut State, req: &Request<Bytes>) -> Handled {
    let body = body_json(req)?;
    let id = field(&body, "applicationKeyId")?;
    let key = if let Some(key) = st.keys.remove(id) {
        st.revoked_keys.insert(id.to_owned(), key.clone());
        key
    } else {
        st.revoked_keys
            .get(id)
            .cloned()
            .ok_or_else(|| bad_request(format!("application key does not exist: {id}")))?
    };
    ok_json(&key_v4(key))
}

fn create_bucket(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let name = field(&v, "bucketName")?;
    if st.buckets.iter().any(|b| b.bucket_name == name) {
        return Err(err(
            409,
            "duplicate_bucket_name",
            "Bucket name is already in use",
        ));
    }
    let ty = BucketType::from(field(&v, "bucketType")?.to_string());
    let mut b = st.new_bucket(name, ty);
    apply_bucket_settings(&mut b, &v)?;
    st.register_bucket(b.clone());
    ok_json(&bucket_wire(&b))
}

/// Stores the settable bucket fields; they are echoed, never enforced.
fn apply_bucket_settings(b: &mut Bucket, v: &Value) -> Result<(), Reply> {
    if let Some(info) = v.get("bucketInfo") {
        b.bucket_info = serde_json::from_value(info.clone())
            .map_err(|_| bad_request("bucketInfo must map strings to strings"))?;
    }
    for (key, target) in [
        ("corsRules", &mut b.cors_rules),
        ("lifecycleRules", &mut b.lifecycle_rules),
    ] {
        if let Some(rules) = v.get(key) {
            *target = serde_json::from_value(rules.clone())
                .map_err(|_| bad_request(format!("{key} must be an array")))?;
        }
    }
    if let Some(lock) = b
        .file_lock_configuration
        .as_mut()
        .and_then(|envelope| envelope.value.as_mut())
    {
        if v.get("fileLockEnabled").and_then(Value::as_bool) == Some(true) {
            lock["isFileLockEnabled"] = json!(true);
        }
        if let Some(retention) = v.get("defaultRetention") {
            lock["defaultRetention"] = retention.clone();
        }
    }
    if let Some(value) = v.get("defaultServerSideEncryption") {
        let encryption: Encryption = serde_json::from_value(value.clone())
            .map_err(|_| bad_request("invalid default encryption"))?;
        if encryption != Encryption::SseB2(EncryptionAlgorithm::Aes256) {
            return Err(bad_request("unsupported default encryption"));
        }
        b.default_server_side_encryption = Some(encryption);
    }
    if let Some(config) = v.get("replicationConfiguration") {
        b.replication_configuration = Some(crate::types::bucket::ReadAuthorized {
            is_client_authorized_to_read: true,
            value: Some(config.clone()),
        });
    }
    Ok(())
}

fn list_buckets(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let id = v.get("bucketId").and_then(Value::as_str);
    let name = v.get("bucketName").and_then(Value::as_str);
    let types: Option<Vec<&str>> = v
        .get("bucketTypes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect());
    let mut buckets: Vec<Bucket> = st
        .buckets
        .iter()
        .filter(|b| id.is_none_or(|i| b.bucket_id.as_str() == i))
        .filter(|b| name.is_none_or(|n| b.bucket_name == n))
        // Like the service: `bucketTypes` filters by type, and "all" matches every type.
        .filter(|b| {
            types
                .as_ref()
                .is_none_or(|t| t.contains(&"all") || t.contains(&b.bucket_type.as_str()))
        })
        .cloned()
        .collect();
    buckets.sort_by(|a, b| a.bucket_name.cmp(&b.bucket_name));
    ok_json(&json!({"buckets":buckets.iter().map(bucket_wire).collect::<Vec<_>>()}))
}

fn update_bucket(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let i = bucket_index(st, &v)?;
    let mut b = st.buckets[i].clone();
    if let Some(rev) = v.get("ifRevisionIs").and_then(Value::as_i64)
        && rev != b.revision
    {
        return Err(err(
            409,
            "conflict",
            "ifRevisionIs does not match the bucket revision",
        ));
    }
    if let Some(t) = v.get("bucketType").and_then(Value::as_str) {
        b.bucket_type = BucketType::from(t.to_string());
    }
    apply_bucket_settings(&mut b, &v)?;
    b.revision += 1;
    st.buckets[i] = b.clone();
    ok_json(&bucket_wire(&b))
}

fn delete_bucket(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let i = bucket_index(st, &v)?;
    let id = st.buckets[i].bucket_id.as_str().to_string();
    let has_files = st.files.get(&id).is_some_and(|f| !f.is_empty());
    let has_large = st.large.values().any(|l| l.bucket_id == id);
    if has_files || has_large {
        return Err(err(
            400,
            "cannot_delete_non_empty_bucket",
            "Cannot delete non-empty bucket",
        ));
    }
    st.notification_rules.remove(&id);
    ok_json(&bucket_wire(&st.buckets.remove(i)))
}

fn notification_error(code: &str) -> Reply {
    err(400, code, "invalid notification rule configuration")
}

fn get_notification_rules(st: &State, req: &Request<Bytes>) -> Handled {
    if req.method() != Method::GET {
        return Err(err(405, "method_not_allowed", "GET required"));
    }
    let id = query_param(req, "bucketId").ok_or_else(|| bad_request("missing bucketId"))?;
    if st.bucket_by_id(&id).is_none() {
        return Err(bad_request("invalid bucketId"));
    }
    let rules = st.notification_rules.get(&id).cloned().unwrap_or_default();
    ok_json(&json!({"bucketId":id,"eventNotificationRules":rules}))
}

fn events_overlap(left: &str, right: &str) -> bool {
    left == right
        || left
            .strip_suffix('*')
            .is_some_and(|prefix| right.starts_with(prefix))
        || right
            .strip_suffix('*')
            .is_some_and(|prefix| left.starts_with(prefix))
}

// Event types currently documented by B2; the simulator can be updated when B2 adds more.
fn valid_notification_event(event: &str) -> bool {
    matches!(
        event,
        "b2:ObjectCreated:Upload"
            | "b2:ObjectCreated:MultipartUpload"
            | "b2:ObjectCreated:Copy"
            | "b2:ObjectCreated:Replica"
            | "b2:ObjectCreated:MultipartReplica"
            | "b2:ObjectCreated:*"
            | "b2:ObjectDeleted:Delete"
            | "b2:ObjectDeleted:LifecycleRule"
            | "b2:ObjectDeleted:*"
            | "b2:HideMarkerCreated:Hide"
            | "b2:HideMarkerCreated:LifecycleRule"
            | "b2:HideMarkerCreated:*"
            | "b2:MultipartUploadCreated:LiveRead"
            | "b2:MultipartUploadCreated:*"
    )
}

fn set_notification_rules(st: &mut State, req: &Request<Bytes>) -> Handled {
    if req.method() != Method::POST {
        return Err(err(405, "method_not_allowed", "POST required"));
    }
    let body = body_json(req)?;
    let bucket_id = field(&body, "bucketId")?;
    if st.bucket_by_id(bucket_id).is_none() {
        return Err(bad_request("invalid bucketId"));
    }
    let supplied = body
        .get("eventNotificationRules")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_request("eventNotificationRules must be an array"))?;
    if supplied.len() > 25 {
        return Err(notification_error("too_many_event_notification_rules"));
    }
    let mut names = std::collections::HashSet::new();
    let mut prefixes: Vec<(String, Vec<String>)> = Vec::new();
    let mut rules = Vec::with_capacity(supplied.len());
    for rule in supplied {
        let name = field(rule, "name")?;
        if name.is_empty() || !names.insert(name.to_string()) {
            return Err(notification_error("rule_name_invalid"));
        }
        if rule.get("isEnabled").and_then(Value::as_bool).is_none() {
            return Err(bad_request("invalid isEnabled"));
        }
        let prefix = field(rule, "objectNamePrefix")?;
        let events = rule
            .get("eventTypes")
            .and_then(Value::as_array)
            .filter(|values| !values.is_empty())
            .ok_or_else(|| notification_error("event_types_empty"))?;
        let mut parsed_events = Vec::new();
        for event in events {
            let event = event
                .as_str()
                .filter(|event| valid_notification_event(event))
                .ok_or_else(|| notification_error("event_type_invalid"))?;
            if parsed_events
                .iter()
                .any(|existing: &String| events_overlap(existing, event))
            {
                return Err(notification_error("event_type_overlap"));
            }
            parsed_events.push(event.to_string());
        }
        if prefixes.iter().any(|(other_prefix, other_events)| {
            (prefix.starts_with(other_prefix) || other_prefix.starts_with(prefix))
                && parsed_events.iter().any(|event| {
                    other_events
                        .iter()
                        .any(|other| events_overlap(event, other))
                })
        }) {
            return Err(notification_error("prefix_overlap"));
        }
        prefixes.push((prefix.to_string(), parsed_events));
        let target = rule
            .get("targetConfiguration")
            .and_then(Value::as_object)
            .ok_or_else(|| bad_request("invalid targetConfiguration"))?;
        if target.get("targetType").and_then(Value::as_str) != Some("webhook") {
            return Err(bad_request("invalid targetType"));
        }
        let url = target
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| notification_error("target_url_invalid"))?;
        let uri: http::Uri = url
            .parse()
            .map_err(|_| notification_error("target_url_invalid"))?;
        if uri.scheme_str() != Some("https") {
            return Err(notification_error("target_url_protocol_invalid"));
        }
        let host = uri
            .host()
            .ok_or_else(|| notification_error("target_url_invalid"))?
            .to_ascii_lowercase();
        if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
            return Err(notification_error("target_url_invalid"));
        }
        if host == "backblaze.com"
            || host.ends_with(".backblaze.com")
            || host == "backblazeb2.com"
            || host.ends_with(".backblazeb2.com")
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok()
        {
            return Err(notification_error("target_url_domain_invalid"));
        }
        if let Some(secret) = target
            .get("hmacSha256SigningSecret")
            .filter(|v| !v.is_null())
        {
            let secret = secret
                .as_str()
                .ok_or_else(|| notification_error("signing_secret_invalid"))?;
            if secret.len() != 32 || !secret.bytes().all(|c| c.is_ascii_alphanumeric()) {
                return Err(notification_error("signing_secret_invalid"));
            }
        }
        if let Some(batch) = target.get("maxEventsPerBatch")
            && !batch.as_u64().is_some_and(|n| (1..=50).contains(&n))
        {
            return Err(bad_request("invalid maxEventsPerBatch"));
        }
        if let Some(headers) = target.get("customHeaders") {
            let headers = headers
                .as_array()
                .ok_or_else(|| bad_request("invalid customHeaders"))?;
            if headers.len() > 10 {
                return Err(notification_error("too_many_custom_headers"));
            }
            let mut seen = std::collections::HashSet::new();
            let mut size = 0_usize;
            for header in headers {
                let name = header
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| notification_error("custom_header_name_empty"))?;
                let value = header
                    .get("value")
                    .and_then(Value::as_str)
                    .ok_or_else(|| notification_error("custom_header_value_invalid"))?;
                let name = http::header::HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| notification_error("custom_header_name_invalid"))?;
                if name.as_str().starts_with("x-bz-") {
                    return Err(notification_error("custom_header_name_disallowed"));
                }
                if !seen.insert(name.as_str().to_string()) {
                    return Err(notification_error("custom_header_name_conflict"));
                }
                HeaderValue::from_str(value)
                    .map_err(|_| notification_error("custom_header_value_invalid"))?;
                size = size.saturating_add(
                    codec::encode_info(name.as_str()).len() + codec::encode_info(value).len() + 3,
                );
            }
            if size > 2048 {
                return Err(notification_error("custom_header_size_invalid"));
            }
        }
        let mut stored = rule.clone();
        let object = stored
            .as_object_mut()
            .ok_or_else(|| bad_request("invalid rule"))?;
        object.insert("isSuspended".into(), json!(false));
        object.insert("suspensionReason".into(), json!(""));
        rules.push(stored);
    }
    rules.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    st.notification_rules
        .insert(bucket_id.to_owned(), rules.clone());
    ok_json(&json!({"bucketId":bucket_id,"eventNotificationRules":rules}))
}

fn get_download_authorization(st: &mut State, req: &Request<Bytes>) -> Handled {
    let body = body_json(req)?;
    let index = bucket_index(st, &body)?;
    let bucket_id = st.buckets[index].bucket_id.to_string();
    let prefix = field(&body, "fileNamePrefix")?.to_string();
    let seconds = body
        .get("validDurationInSeconds")
        .and_then(Value::as_u64)
        .filter(|value| (1..=604_800).contains(value))
        .ok_or_else(|| bad_request("invalid token lifetime"))?;
    let disposition = match body.get("b2ContentDisposition") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| bad_request("invalid content disposition"))?
                .to_string(),
        ),
    };
    if disposition
        .as_deref()
        .is_some_and(|value| value.contains(['\r', '\n']))
    {
        return Err(bad_request("invalid content disposition"));
    }
    let token = format!("sim-download-{:021}", st.bump());
    let expires = st.now() + std::time::Duration::from_secs(seconds);
    st.download_grants.insert(
        token.clone(),
        DownloadGrant {
            bucket_id: bucket_id.clone(),
            prefix: prefix.clone(),
            disposition,
            expires,
        },
    );
    ok_json(&json!({"bucketId":bucket_id,"fileNamePrefix":prefix,"authorizationToken":token}))
}

fn validate_download_grant(st: &State, req: &Request<Bytes>) -> Result<(), Reply> {
    let invalid = || err(401, "bad_auth_token", "Authorization token is invalid");
    let unauthorized = || {
        err(
            401,
            "unauthorized",
            "Download token does not authorize this request",
        )
    };
    let token = header_str(req, "authorization")
        .map(str::to_string)
        .or_else(|| query_param(req, "Authorization"))
        .ok_or_else(invalid)?;
    let grant = st.download_grants.get(&token).ok_or_else(invalid)?;
    if st.now() >= grant.expires {
        return Err(err(401, "expired_auth_token", "Download token has expired"));
    }
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return Err(unauthorized());
    }
    let (bucket_name, encoded_name) = req
        .uri()
        .path()
        .strip_prefix("/file/")
        .and_then(|path| path.split_once('/'))
        .ok_or_else(unauthorized)?;
    let bucket_name = codec::decode_info(bucket_name).map_err(|_| unauthorized())?;
    let name = codec::decode_file_name(encoded_name).map_err(|_| unauthorized())?;
    let bucket_matches = st.buckets.iter().any(|bucket| {
        bucket.bucket_name == bucket_name && bucket.bucket_id.as_str() == grant.bucket_id
    });
    if !bucket_matches
        || !name.starts_with(&grant.prefix)
        || grant.disposition.as_ref().is_some_and(|expected| {
            query_param(req, "b2ContentDisposition").as_deref() != Some(expected.as_str())
        })
    {
        return Err(unauthorized());
    }
    Ok(())
}

fn get_upload_url(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let i = bucket_index(st, &v)?;
    let id = st.buckets[i].bucket_id.clone();
    ok_json(&json!({
        "uploadUrl": format!("{ORIGIN}/upload/file/{id}"),
        "bucketId": id,
        "authorizationToken": UPLOAD_TOKEN,
    }))
}

/// Splits an upload body into data and the expected hex SHA-1, honoring `hex_digits_at_end`.
fn split_checked_body(req: &Request<Bytes>) -> Result<Bytes, Reply> {
    let declared_length = header_str(req, "content-length")
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| bad_request("missing or invalid Content-Length"))?;
    if declared_length != req.body().len() as u64 {
        return Err(bad_request("Content-Length does not match upload body"));
    }
    let declared = header_str(req, "x-bz-content-sha1")
        .ok_or_else(|| bad_request("missing X-Bz-Content-Sha1"))?;
    let body = req.body();
    let (data, expected) = if declared == "hex_digits_at_end" {
        let at = body
            .len()
            .checked_sub(40)
            .ok_or_else(|| bad_request("body too short for trailing SHA-1"))?;
        let tail = std::str::from_utf8(&body[at..])
            .map_err(|_| bad_request("trailing SHA-1 is not hex"))?;
        (body.slice(..at), tail.to_string())
    } else {
        (body.clone(), declared.to_string())
    };
    if hex_sha1(&data) != expected {
        return Err(bad_request("Sha1 did not match data received"));
    }
    Ok(data)
}

fn timestamp(_seq: u64) -> B2TimestampMillis {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    B2TimestampMillis(i64::try_from(millis).unwrap_or(i64::MAX))
}

fn custom_upload_timestamp(
    value: Option<&str>,
    now: B2TimestampMillis,
) -> Result<B2TimestampMillis, Reply> {
    match value {
        None => Ok(now),
        Some(value) if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
            let parsed = value.parse::<i64>().map_err(|_| {
                err(
                    400,
                    "custom_timestamp_invalid",
                    "invalid custom upload timestamp",
                )
            })?;
            if parsed > now.0 {
                return Err(err(
                    400,
                    "custom_timestamp_invalid",
                    "custom upload timestamp is in the future",
                ));
            }
            Ok(B2TimestampMillis(parsed))
        }
        Some(_) => Err(err(
            400,
            "custom_timestamp_invalid",
            "invalid custom upload timestamp",
        )),
    }
}

fn optional_ascii_header<'a>(
    req: &'a Request<Bytes>,
    name: &str,
) -> Result<Option<&'a str>, Reply> {
    req.headers()
        .get(name)
        .map(|value| {
            value
                .to_str()
                .map_err(|_| bad_request(format!("invalid {name} header")))
        })
        .transpose()
}

fn new_file_id(bucket_id: &str, seq: u64) -> FileId {
    FileId::new(format!("4_z{bucket_id}_f{seq:016x}")).unwrap()
}

fn last_segment<'a>(req: &'a Request<Bytes>, prefix: &str) -> &'a str {
    req.uri().path().strip_prefix(prefix).unwrap_or_default()
}

type UploadLockSettings = (
    Option<Box<crate::types::bucket::ReadAuthorized>>,
    Option<Box<crate::types::bucket::ReadAuthorized>>,
);

fn retention_is_active(until: u128, now: u128) -> bool {
    until > now
}

fn upload_lock_settings(
    bucket: &Bucket,
    retention: Option<&Value>,
    hold: Option<&str>,
    upload_timestamp: B2TimestampMillis,
) -> Result<UploadLockSettings, Reply> {
    let enabled = bucket_lock_enabled(bucket);
    if !enabled {
        if retention.is_some() || hold.is_some() {
            return Err(bad_request("Object Lock is not enabled"));
        }
        return Ok((None, None));
    }
    let retention = if let Some(value) = retention {
        let mode = value
            .get("mode")
            .and_then(Value::as_str)
            .filter(|value| matches!(*value, "governance" | "compliance"))
            .ok_or_else(|| bad_request("invalid retention mode"))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let until = value
            .get("retainUntilTimestamp")
            .and_then(Value::as_i64)
            .filter(|value| {
                u128::try_from(*value).is_ok_and(|until| retention_is_active(until, now))
            })
            .ok_or_else(|| bad_request("retention timestamp must be in the future"))?;
        Some(json!({"mode":mode,"retainUntilTimestamp":until}))
    } else {
        let default = bucket
            .file_lock_configuration
            .as_ref()
            .and_then(|e| e.value.as_ref())
            .and_then(|v| v.get("defaultRetention"));
        match default.and_then(|v| v.get("mode")) {
            None | Some(Value::Null) => None,
            Some(Value::String(mode)) if matches!(mode.as_str(), "governance" | "compliance") => {
                let period = default
                    .and_then(|v| v.get("period"))
                    .ok_or_else(|| bad_request("invalid default retention period"))?;
                let duration = period
                    .get("duration")
                    .and_then(Value::as_i64)
                    .filter(|v| *v > 0)
                    .ok_or_else(|| bad_request("invalid default retention duration"))?;
                // Match the sibling simulator's documented convention of 365 days per year.
                let days = match period.get("unit").and_then(Value::as_str) {
                    Some("days") => duration,
                    Some("years") => duration
                        .checked_mul(365)
                        .ok_or_else(|| bad_request("default retention overflow"))?,
                    _ => return Err(bad_request("invalid default retention unit")),
                };
                let until = days
                    .checked_mul(86_400_000)
                    .and_then(|millis| upload_timestamp.0.checked_add(millis))
                    .ok_or_else(|| bad_request("default retention overflow"))?;
                Some(json!({"mode":mode,"retainUntilTimestamp":until}))
            }
            Some(_) => return Err(bad_request("invalid default retention mode")),
        }
    };
    let hold = match hold {
        None => None,
        Some("on") => Some(json!("on")),
        Some("off") => Some(json!("off")),
        _ => return Err(bad_request("invalid legalHold")),
    };
    Ok((
        Some(Box::new(crate::types::bucket::ReadAuthorized {
            is_client_authorized_to_read: true,
            value: retention,
        })),
        Some(Box::new(crate::types::bucket::ReadAuthorized {
            is_client_authorized_to_read: true,
            value: hold,
        })),
    ))
}

fn upload_file(st: &mut State, req: &Request<Bytes>) -> Handled {
    let content_type =
        header_str(req, "content-type").ok_or_else(|| bad_request("missing Content-Type"))?;
    let bucket_id = last_segment(req, "/upload/file/");
    let bucket_index = st
        .bucket_by_id(bucket_id)
        .ok_or_else(|| err(400, "bad_bucket_id", "Bucket does not exist"))?;
    let mode = optional_ascii_header(req, "x-bz-file-retention-mode")?;
    let until = optional_ascii_header(req, "x-bz-file-retention-retain-until-timestamp")?;
    let retention = match (mode, until) {
        (None, None) => None,
        (Some(mode), Some(until)) => Some(
            json!({"mode":mode,"retainUntilTimestamp":until.parse::<i64>().map_err(|_| bad_request("invalid retention timestamp"))?}),
        ),
        _ => {
            return Err(bad_request(
                "retention mode and timestamp must be supplied together",
            ));
        }
    };
    let upload_timestamp = custom_upload_timestamp(
        optional_ascii_header(req, "x-bz-custom-upload-timestamp")?,
        timestamp(0),
    )?;
    let (file_retention, legal_hold) = upload_lock_settings(
        &st.buckets[bucket_index],
        retention.as_ref(),
        optional_ascii_header(req, "x-bz-file-legal-hold")?,
        upload_timestamp,
    )?;
    let explicit_b2 = header_str(req, "x-bz-server-side-encryption");
    let explicit_customer = header_str(req, "x-bz-server-side-encryption-customer-algorithm");
    let customer_key_fingerprint = customer_headers(req)?;
    let encryption = match (explicit_b2, explicit_customer) {
        (Some("AES256"), None) => Some(Encryption::SseB2(EncryptionAlgorithm::Aes256)),
        (None, Some("AES256")) => Some(Encryption::SseC(EncryptionAlgorithm::Aes256)),
        (None, None) => st.buckets[bucket_index]
            .default_server_side_encryption
            .clone(),
        _ => return Err(bad_request("invalid server-side encryption")),
    };
    let name =
        header_str(req, "x-bz-file-name").ok_or_else(|| bad_request("missing X-Bz-File-Name"))?;
    let name = codec::decode_file_name(name).map_err(|e| bad_request(e.to_string()))?;
    let data = split_checked_body(req)?;
    let mut info = BTreeMap::new();
    for (k, v) in req.headers() {
        if let Some(key) = k.as_str().strip_prefix("x-bz-info-") {
            let value = v
                .to_str()
                .map_err(|_| bad_request("non-ASCII info header"))?;
            info.insert(
                codec::decode_info(key).map_err(|e| bad_request(e.to_string()))?,
                codec::decode_info(value).map_err(|e| bad_request(e.to_string()))?,
            );
        }
    }
    let seq = st.bump();
    let version = FileVersion {
        account_id: AccountId::new(ACCOUNT_ID).unwrap(),
        action: FileAction::Upload,
        bucket_id: BucketId::new(bucket_id).unwrap(),
        content_length: data.len() as u64,
        content_md5: None,
        content_sha1: ContentSha1::Digest(Sha1Digest(Sha1::digest(&data).into())),
        content_type: content_type.into(),
        file_id: new_file_id(bucket_id, seq),
        file_info: info,
        file_name: name,
        server_side_encryption: encryption.map(Box::new),
        file_retention,
        legal_hold,
        upload_timestamp,
    };
    st.files
        .entry(bucket_id.into())
        .or_default()
        .push(StoredFile {
            customer_key_fingerprint,
            version: version.clone(),
            data,
            seq,
        });
    ok_json(&file_wire(&version))
}

fn start_large_file(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let i = bucket_index(st, &v)?;
    let bucket_id = st.buckets[i].bucket_id.as_str().to_string();
    let custom = match v.get("customUploadTimestamp") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_str().ok_or_else(|| {
            err(
                400,
                "custom_timestamp_invalid",
                "invalid custom upload timestamp",
            )
        })?),
    };
    let upload_timestamp = custom_upload_timestamp(custom, timestamp(0))?;
    let (file_retention, legal_hold) = upload_lock_settings(
        &st.buckets[i],
        v.get("fileRetention"),
        v.get("legalHold")
            .map(|value| {
                value
                    .as_str()
                    .ok_or_else(|| bad_request("invalid legalHold"))
            })
            .transpose()?,
        upload_timestamp,
    )?;
    let file_name = field(&v, "fileName")?.to_string();
    let (encryption, customer_key_fingerprint) = if let Some(value) = v.get("serverSideEncryption")
    {
        let mode = value.get("mode").and_then(Value::as_str);
        let algorithm = value.get("algorithm").and_then(Value::as_str);
        match (mode, algorithm) {
            (Some("SSE-B2"), Some("AES256")) => {
                (Some(Encryption::SseB2(EncryptionAlgorithm::Aes256)), None)
            }
            (Some("SSE-C"), Some("AES256")) => {
                let fingerprint = customer_fingerprint(
                    algorithm,
                    value.get("customerKey").and_then(Value::as_str),
                    value.get("customerKeyMd5").and_then(Value::as_str),
                )?;
                if fingerprint.is_none() {
                    return Err(bad_request("missing customer encryption key"));
                }
                (
                    Some(Encryption::SseC(EncryptionAlgorithm::Aes256)),
                    fingerprint,
                )
            }
            _ => return Err(bad_request("unsupported server-side encryption")),
        }
    } else {
        (st.buckets[i].default_server_side_encryption.clone(), None)
    };
    let content_type = field(&v, "contentType")?.to_string();
    HeaderValue::from_str(&content_type).map_err(|_| bad_request("invalid contentType"))?;
    let file_info: BTreeMap<String, String> = match v.get("fileInfo") {
        Some(f) => serde_json::from_value(f.clone())
            .map_err(|_| bad_request("fileInfo must map strings to strings"))?,
        None => BTreeMap::new(),
    };
    let seq = st.bump();
    let version = FileVersion {
        account_id: AccountId::new(ACCOUNT_ID).unwrap(),
        action: FileAction::Start,
        bucket_id: BucketId::new(bucket_id.clone()).unwrap(),
        content_length: 0,
        content_md5: None,
        content_sha1: ContentSha1::None,
        content_type: content_type.clone(),
        file_id: new_file_id(&bucket_id, seq),
        file_info: file_info.clone(),
        file_name: file_name.clone(),
        server_side_encryption: encryption.clone().map(Box::new),
        file_retention: file_retention.clone(),
        legal_hold: legal_hold.clone(),
        upload_timestamp,
    };
    st.issued_large_ids
        .insert(version.file_id.as_str().to_owned());
    st.large.insert(
        version.file_id.as_str().into(),
        LargeFile {
            customer_key_fingerprint,
            bucket_id,
            file_name,
            content_type,
            file_info,
            encryption,
            file_retention,
            legal_hold,
            upload_timestamp,
            started_seq: seq,
            parts: BTreeMap::new(),
        },
    );
    ok_json(&file_wire(&version))
}

fn unfinished_value(id: &str, large: &LargeFile) -> Value {
    let encryption = large.encryption.as_ref().unwrap_or(&Encryption::None);
    json!({"accountId":ACCOUNT_ID,"action":"start","bucketId":large.bucket_id,
        "contentLength":0,"contentMd5":null,"contentSha1":"none","contentType":large.content_type,
        "fileId":id,"fileInfo":large.file_info,"fileName":large.file_name,
        "serverSideEncryption":encryption_wire(encryption),
        "fileRetention":large.file_retention.as_deref().map(readable_wire),
        "legalHold":large.legal_hold.as_deref().map(readable_wire),
        "uploadTimestamp":large.upload_timestamp.0})
}

fn resume_request(req: &Request<Bytes>, numeric: &[&str]) -> Result<Value, Reply> {
    match *req.method() {
        Method::POST => body_json(req),
        Method::GET => {
            let mut result = serde_json::Map::new();
            if let Some(query) = req.uri().query() {
                for pair in query.split('&') {
                    let (key, value) = pair
                        .split_once('=')
                        .ok_or_else(|| bad_request("invalid query"))?;
                    let key = codec::decode_info(key).map_err(|_| bad_request("invalid query"))?;
                    let value =
                        codec::decode_info(value).map_err(|_| bad_request("invalid query"))?;
                    let value = if numeric.contains(&key.as_str()) {
                        value
                            .parse::<u64>()
                            .map_or_else(|_| json!(value), |number| json!(number))
                    } else {
                        json!(value)
                    };
                    if result.insert(key, value).is_some() {
                        return Err(bad_request("duplicate query parameter"));
                    }
                }
            }
            Ok(Value::Object(result))
        }
        _ => Err(err(405, "method_not_allowed", "GET or POST required")),
    }
}

fn list_unfinished_large_files(st: &State, req: &Request<Bytes>) -> Handled {
    let body = resume_request(req, &["maxFileCount"])?;
    let bucket = bucket_index(st, &body)?;
    let bucket_id = st.buckets[bucket].bucket_id.as_str();
    let prefix = match body.get("namePrefix") {
        None | Some(Value::Null) => "",
        Some(value) => value
            .as_str()
            .ok_or_else(|| bad_request("invalid namePrefix"))?,
    };
    let limit = match body.get("maxFileCount") {
        None | Some(Value::Null) => 100,
        Some(value) => value
            .as_u64()
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| bad_request("invalid maxFileCount"))? as usize,
    };
    let start = match body.get("startFileId") {
        None | Some(Value::Null) => 0,
        Some(value) => {
            let cursor = value
                .as_str()
                .ok_or_else(|| bad_request("invalid startFileId"))?;
            if !st.issued_large_ids.contains(cursor) {
                return Err(bad_request("invalid startFileId"));
            }
            let expected = format!("4_z{bucket_id}_f");
            let suffix = cursor
                .strip_prefix(&expected)
                .filter(|s| s.len() == 16)
                .ok_or_else(|| bad_request("invalid startFileId"))?;
            u64::from_str_radix(suffix, 16).map_err(|_| bad_request("invalid startFileId"))?
        }
    };
    let mut files: Vec<_> = st
        .large
        .iter()
        .filter(|(_, file)| {
            file.bucket_id == bucket_id
                && file.file_name.starts_with(prefix)
                && file.started_seq >= start
        })
        .collect();
    files.sort_by_key(|(_, file)| file.started_seq);
    let next = files.get(limit).map(|(id, _)| id.as_str());
    let values: Vec<_> = files
        .iter()
        .take(limit)
        .map(|(id, file)| unfinished_value(id, file))
        .collect();
    ok_json(&json!({"files":values,"nextFileId":next}))
}

fn list_parts(st: &State, req: &Request<Bytes>) -> Handled {
    let body = resume_request(req, &["startPartNumber", "maxPartCount"])?;
    let id = field(&body, "fileId")?;
    let large = st
        .large
        .get(id)
        .ok_or_else(|| bad_request("large file is not in progress"))?;
    let start = match body.get("startPartNumber") {
        None | Some(Value::Null) => 1,
        Some(value) => value
            .as_u64()
            .filter(|n| (1..=MAX_PARTS as u64).contains(n))
            .ok_or_else(|| bad_request("invalid startPartNumber"))? as u32,
    };
    let limit = match body.get("maxPartCount") {
        None | Some(Value::Null) => 100,
        Some(value) => value
            .as_u64()
            .filter(|n| (1..=1000).contains(n))
            .ok_or_else(|| bad_request("invalid maxPartCount"))? as usize,
    };
    let mut entries = large.parts.range(start..);
    let mut parts = Vec::new();
    for (number, (data, sha, uploaded)) in entries.by_ref().take(limit) {
        parts.push(json!({"fileId":id,"partNumber":number,"contentLength":data.len(),"contentSha1":sha,"contentMd5":null,"serverSideEncryption":large.encryption.as_ref().map(encryption_wire),"uploadTimestamp":uploaded.0}));
    }
    let next = entries.next().map(|(number, _)| *number);
    ok_json(&json!({"parts":parts,"nextPartNumber":next}))
}

fn large_mut<'a>(st: &'a mut State, file_id: &str) -> Result<&'a mut LargeFile, Reply> {
    st.large
        .get_mut(file_id)
        .ok_or_else(|| bad_request(format!("Large file {file_id} is not in progress")))
}

fn get_upload_part_url(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let id = field(&v, "fileId")?;
    large_mut(st, id)?;
    ok_json(&json!({
        "fileId": id,
        "uploadUrl": format!("{ORIGIN}/upload/part/{id}"),
        "authorizationToken": PART_TOKEN,
    }))
}

fn upload_part(st: &mut State, req: &Request<Bytes>) -> Handled {
    let file_id = last_segment(req, "/upload/part/");
    require_customer_key(&large_mut(st, file_id)?.customer_key_fingerprint, req)?;
    let n: u32 = header_str(req, "x-bz-part-number")
        .and_then(|s| s.parse().ok())
        .filter(|n| (1..=MAX_PARTS).contains(n))
        .ok_or_else(|| bad_request("X-Bz-Part-Number must be 1 to 10000"))?;
    let data = split_checked_body(req)?;
    let sha = hex_sha1(&data);
    let len = data.len();
    let seq = st.bump();
    let uploaded = timestamp(seq);
    large_mut(st, file_id)?
        .parts
        .insert(n, (data, sha.clone(), uploaded));
    ok_json(&json!({
        "fileId": file_id,
        "partNumber": n,
        "contentLength": len,
        "contentSha1": sha,
        "uploadTimestamp": uploaded.0,
    }))
}

fn finish_large_file(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let file_id = field(&v, "fileId")?.to_string();
    let hashes: Vec<&str> = v
        .get("partSha1Array")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_request("missing partSha1Array"))?
        .iter()
        .map(|h| h.as_str().unwrap_or_default())
        .collect();
    let large = large_mut(st, &file_id)?;
    if large.parts.len() < 2 {
        return Err(bad_request("A large file must have at least 2 parts"));
    }
    if hashes.len() != large.parts.len() {
        return Err(bad_request(
            "partSha1Array does not match the uploaded parts",
        ));
    }
    let last = large.parts.len();
    let mut data = Vec::new();
    for (i, (n, (bytes, sha, _))) in large.parts.iter().enumerate() {
        if *n as usize != i + 1 {
            return Err(bad_request(format!("Part {} is missing", i + 1)));
        }
        if hashes[i] != sha {
            return Err(bad_request(format!("Part {n} SHA-1 does not match")));
        }
        if i + 1 != last && bytes.len() < MIN_PART {
            return Err(bad_request(format!(
                "Part {n} is smaller than the minimum part size"
            )));
        }
        data.extend_from_slice(bytes);
    }
    let large = st.large.remove(&file_id).unwrap();
    let file_info = large.file_info;
    let seq = st.bump();
    let version = FileVersion {
        account_id: AccountId::new(ACCOUNT_ID).unwrap(),
        action: FileAction::Upload,
        bucket_id: BucketId::new(large.bucket_id.clone()).unwrap(),
        content_length: data.len() as u64,
        content_md5: None,
        content_sha1: ContentSha1::None,
        content_type: large.content_type,
        file_id: FileId::new(file_id).unwrap(),
        file_info,
        file_name: large.file_name,
        server_side_encryption: large.encryption.map(Box::new),
        file_retention: large.file_retention,
        legal_hold: large.legal_hold,
        upload_timestamp: large.upload_timestamp,
    };
    st.files
        .entry(large.bucket_id)
        .or_default()
        .push(StoredFile {
            customer_key_fingerprint: large.customer_key_fingerprint,
            version: version.clone(),
            data: data.into(),
            seq,
        });
    ok_json(&file_wire(&version))
}

fn cancel_large_file(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let id = field(&v, "fileId")?;
    large_mut(st, id)?;
    let l = st.large.remove(id).unwrap();
    ok_json(&json!({
        "fileId": id,
        "accountId": ACCOUNT_ID,
        "bucketId": l.bucket_id,
        "fileName": l.file_name,
    }))
}

fn query_param(req: &Request<Bytes>, key: &str) -> Option<String> {
    req.uri()
        .query()?
        .split('&')
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| *k == key)
        .and_then(|(_, v)| codec::decode_info(v).ok())
}

fn validate_copy_part_size(size: u64) -> Result<(), Reply> {
    if size == 0 {
        return Err(bad_request("copy part must not be empty"));
    }
    if size > 5_000_000_000 {
        return Err(err(400, "source_too_large", "copied part exceeds 5 GB"));
    }
    Ok(())
}

fn validate_copy_file_size(size: u64) -> Result<(), Reply> {
    if size >= 5_000_000_000 {
        return Err(err(
            400,
            "source_too_large",
            "copied file must be smaller than 5 GB",
        ));
    }
    Ok(())
}

fn copy_source(st: &State, body: &Value) -> Result<StoredFile, Reply> {
    let id = field(body, "sourceFileId")?;
    let source = st
        .find_file(id)
        .filter(|file| file.version.action != FileAction::Hide)
        .ok_or_else(|| err(404, "not_found", "source file not found"))?;
    let supplied = body.get("sourceServerSideEncryption");
    if let Some(value) = supplied
        && value.get("mode").and_then(Value::as_str) != Some("SSE-C")
    {
        return Err(bad_request("invalid source encryption mode"));
    }
    let fingerprint = if let Some(value) = supplied {
        Some(
            customer_fingerprint(
                value.get("algorithm").and_then(Value::as_str),
                value.get("customerKey").and_then(Value::as_str),
                value.get("customerKeyMd5").and_then(Value::as_str),
            )?
            .ok_or_else(|| bad_request("missing customer encryption key"))?,
        )
    } else {
        None
    };
    match (&source.customer_key_fingerprint, &fingerprint) {
        (Some(expected), Some(actual))
            if expected.0.expose_secret() == actual.0.expose_secret() => {}
        (None, None) => (),
        (Some(_), _) => {
            return Err(err(
                403,
                "access_denied",
                "customer encryption key does not match",
            ));
        }
        (None, Some(_)) => return Err(bad_request("source does not use customer encryption")),
    }
    Ok(source.clone())
}

fn copy_bytes(source: &StoredFile, body: &Value) -> Result<Bytes, Reply> {
    match body.get("range") {
        None => Ok(source.data.clone()),
        Some(value) => {
            let range = value
                .as_str()
                .ok_or_else(|| bad_request("range must be a string"))?;
            let (start, end) = parse_range(range, source.data.len())
                .ok_or_else(|| err(416, "range_not_satisfiable", "range is not satisfiable"))?;
            Ok(source.data.slice(start..=end))
        }
    }
}

fn copy_file(st: &mut State, req: &Request<Bytes>) -> Handled {
    let body = body_json(req)?;
    let source = copy_source(st, &body)?;
    let bucket_id = match body.get("destinationBucketId") {
        None | Some(Value::Null) => source.version.bucket_id.as_str(),
        Some(value) => value
            .as_str()
            .ok_or_else(|| bad_request("destinationBucketId must be a string"))?,
    };
    let bucket_index = st
        .bucket_by_id(bucket_id)
        .ok_or_else(|| err(400, "bad_bucket_id", "bucket does not exist"))?;
    let upload_timestamp = timestamp(0);
    let (file_retention, legal_hold) = upload_lock_settings(
        &st.buckets[bucket_index],
        body.get("fileRetention"),
        body.get("legalHold")
            .map(|value| {
                value
                    .as_str()
                    .ok_or_else(|| bad_request("invalid legalHold"))
            })
            .transpose()?,
        upload_timestamp,
    )?;
    let name = field(&body, "fileName")?;
    if name.is_empty() || name.len() > codec::MAX_FILE_NAME_BYTES {
        return Err(bad_request("invalid fileName"));
    }
    let data = copy_bytes(&source, &body)?;
    validate_copy_file_size(data.len() as u64)?;
    let directive = match body.get("metadataDirective") {
        None | Some(Value::Null) => "COPY",
        Some(value) => value
            .as_str()
            .ok_or_else(|| bad_request("metadataDirective must be a string"))?,
    };
    let (content_type, file_info) = match directive {
        "COPY" if body.get("contentType").is_none() && body.get("fileInfo").is_none() => (
            source.version.content_type.clone(),
            source.version.file_info.clone(),
        ),
        "REPLACE" => {
            let content_type = field(&body, "contentType")?;
            if content_type.is_empty() {
                return Err(bad_request("contentType must not be empty"));
            }
            HeaderValue::from_str(content_type).map_err(|_| bad_request("invalid contentType"))?;
            let info = match body.get("fileInfo") {
                Some(info) => serde_json::from_value(info.clone())
                    .map_err(|_| bad_request("fileInfo must map strings to strings"))?,
                None => BTreeMap::new(),
            };
            (content_type.to_string(), info)
        }
        _ => return Err(bad_request("invalid metadata directive")),
    };
    let (encryption, fingerprint) = match body.get("destinationServerSideEncryption") {
        None => (
            st.buckets[bucket_index]
                .default_server_side_encryption
                .clone(),
            None,
        ),
        Some(value) => match (
            value.get("mode").and_then(Value::as_str),
            value.get("algorithm").and_then(Value::as_str),
        ) {
            (Some("SSE-B2"), Some("AES256")) => {
                (Some(Encryption::SseB2(EncryptionAlgorithm::Aes256)), None)
            }
            (Some("SSE-C"), Some("AES256")) => {
                let fingerprint = customer_fingerprint(
                    Some("AES256"),
                    value.get("customerKey").and_then(Value::as_str),
                    value.get("customerKeyMd5").and_then(Value::as_str),
                )?;
                if fingerprint.is_none() {
                    return Err(bad_request("missing customer encryption key"));
                }
                (
                    Some(Encryption::SseC(EncryptionAlgorithm::Aes256)),
                    fingerprint,
                )
            }
            _ => return Err(bad_request("invalid destination encryption")),
        },
    };
    let secure = encryption.is_some()
        || body.get("fileRetention").is_some()
        || body.get("legalHold").is_some();
    let mut metadata_bytes = "X-Bz-File-Name".len()
        + codec::encode_file_name(name)
            .map_err(|_| bad_request("invalid fileName"))?
            .len();
    if !secure {
        metadata_bytes += 4;
    }
    if file_info.len() > 10 {
        return Err(bad_request("too many file information entries"));
    }
    for (key, value) in &file_info {
        if key.is_empty() {
            return Err(bad_request("empty file information name"));
        }
        metadata_bytes = metadata_bytes.saturating_add(
            "x-bz-info-".len()
                + codec::encode_info(key).len()
                + codec::encode_info(value).len()
                + if secure { 0 } else { 4 },
        );
    }
    if metadata_bytes > if secure { 2048 } else { 7000 } {
        return Err(bad_request("file information too large"));
    }
    let bucket_id = bucket_id.to_owned();
    let seq = st.bump();
    let version = FileVersion {
        account_id: AccountId::new(ACCOUNT_ID).unwrap(),
        action: FileAction::Copy,
        bucket_id: BucketId::new(bucket_id.clone()).unwrap(),
        content_length: data.len() as u64,
        content_md5: None,
        content_sha1: ContentSha1::Digest(Sha1Digest(Sha1::digest(&data).into())),
        content_type,
        file_id: new_file_id(&bucket_id, seq),
        file_info,
        file_name: name.into(),
        server_side_encryption: encryption.map(Box::new),
        file_retention,
        legal_hold,
        upload_timestamp,
    };
    st.files.entry(bucket_id).or_default().push(StoredFile {
        customer_key_fingerprint: fingerprint,
        version: version.clone(),
        data,
        seq,
    });
    ok_json(&file_wire(&version))
}

fn copy_part(st: &mut State, req: &Request<Bytes>) -> Handled {
    let body = body_json(req)?;
    let source = copy_source(st, &body)?;
    let large_id = field(&body, "largeFileId")?;
    let part = body
        .get("partNumber")
        .and_then(Value::as_u64)
        .filter(|n| (1..=MAX_PARTS as u64).contains(n))
        .ok_or_else(|| bad_request("invalid partNumber"))? as u32;
    let data = copy_bytes(&source, &body)?;
    validate_copy_part_size(data.len() as u64)?;
    let expected = large_mut(st, large_id)?.customer_key_fingerprint.clone();
    let supplied = if let Some(value) = body.get("destinationServerSideEncryption") {
        if value.get("mode").and_then(Value::as_str) != Some("SSE-C") {
            return Err(bad_request("invalid destination encryption mode"));
        }
        Some(
            customer_fingerprint(
                value.get("algorithm").and_then(Value::as_str),
                value.get("customerKey").and_then(Value::as_str),
                value.get("customerKeyMd5").and_then(Value::as_str),
            )?
            .ok_or_else(|| bad_request("missing customer encryption key"))?,
        )
    } else {
        None
    };
    match (&expected, &supplied) {
        (Some(expected), Some(actual))
            if expected.0.expose_secret() == actual.0.expose_secret() => {}
        (None, None) => (),
        (Some(_), _) => {
            return Err(err(
                403,
                "access_denied",
                "destination customer key does not match",
            ));
        }
        (None, Some(_)) => return Err(bad_request("destination does not use customer encryption")),
    }
    let sha = hex_sha1(&data);
    let length = data.len();
    let seq = st.bump();
    let uploaded = timestamp(seq);
    large_mut(st, large_id)?
        .parts
        .insert(part, (data, sha.clone(), uploaded));
    ok_json(
        &json!({"fileId": large_id, "partNumber": part, "contentLength": length, "contentSha1": sha, "uploadTimestamp": uploaded.0}),
    )
}

fn hide_marker_value(version: &FileVersion) -> Value {
    let mut marker = file_wire(version);
    marker["contentSha1"] = Value::Null;
    marker
}

fn hide_file(st: &mut State, req: &Request<Bytes>) -> Handled {
    let body = body_json(req)?;
    let index = bucket_index(st, &body)?;
    let bucket_id = st.buckets[index].bucket_id.clone();
    let name = field(&body, "fileName")?;
    if name.is_empty() || name.len() > codec::MAX_FILE_NAME_BYTES {
        return Err(bad_request("invalid fileName"));
    }
    let latest = st
        .files
        .get(bucket_id.as_str())
        .and_then(|files| {
            files
                .iter()
                .filter(|file| file.version.file_name == name)
                .max_by_key(|file| file.seq)
        })
        .ok_or_else(|| err(404, "not_found", "file not found"))?;
    if latest.version.action == FileAction::Hide {
        return Err(err(400, "already_hidden", "file is already hidden"));
    }
    let seq = st.bump();
    let version = FileVersion {
        account_id: AccountId::new(ACCOUNT_ID).unwrap(),
        action: FileAction::Hide,
        bucket_id: bucket_id.clone(),
        content_length: 0,
        content_md5: None,
        content_sha1: ContentSha1::None,
        content_type: "application/x-bz-hide-marker".into(),
        file_id: new_file_id(bucket_id.as_str(), seq),
        file_info: BTreeMap::new(),
        file_name: name.into(),
        server_side_encryption: None,
        file_retention: None,
        legal_hold: None,
        upload_timestamp: timestamp(seq),
    };
    st.files
        .entry(bucket_id.to_string())
        .or_default()
        .push(StoredFile {
            customer_key_fingerprint: None,
            version: version.clone(),
            data: Bytes::new(),
            seq,
        });
    ok_json(&hide_marker_value(&version))
}

fn download_by_name(st: &mut State, req: &Request<Bytes>) -> Handled {
    let rest = last_segment(req, "/file/");
    let (bucket, name) = rest
        .split_once('/')
        .ok_or_else(|| err(404, "not_found", "missing file name"))?;
    let bucket = codec::decode_info(bucket).map_err(|e| bad_request(e.to_string()))?;
    let name = codec::decode_file_name(name).map_err(|e| bad_request(e.to_string()))?;
    let b = st
        .buckets
        .iter()
        .find(|b| b.bucket_name == bucket)
        .ok_or_else(|| err(404, "not_found", format!("bucket {bucket} not found")))?;
    let file = st
        .files
        .get(b.bucket_id.as_str())
        .and_then(|fs| {
            fs.iter()
                .filter(|f| f.version.file_name == name)
                .max_by_key(|f| f.seq)
        })
        .ok_or_else(|| err(404, "not_found", format!("file {name} not found")))?;
    if file.version.action == FileAction::Hide {
        return Err(err(404, "not_found", "file is hidden"));
    }
    serve(file, req)
}

fn download_by_id(st: &mut State, req: &Request<Bytes>) -> Handled {
    let id = query_param(req, "fileId").ok_or_else(|| bad_request("missing fileId"))?;
    let file = st
        .find_file(&id)
        .ok_or_else(|| err(404, "not_found", format!("file {id} not found")))?;
    if file.version.action == FileAction::Hide {
        return Err(err(404, "not_found", "file is a hide marker"));
    }
    serve(file, req)
}

/// Parses `bytes=a-b`, `bytes=a-` or `bytes=-n` against `total`; `None` is unsatisfiable.
fn parse_range(spec: &str, total: usize) -> Option<(usize, usize)> {
    let (a, b) = spec.strip_prefix("bytes=")?.split_once('-')?;
    let (start, end) = if a.is_empty() {
        let n: usize = b.parse().ok().filter(|n| *n > 0)?;
        (total.saturating_sub(n), total.checked_sub(1)?)
    } else {
        let start: usize = a.parse().ok()?;
        let end = if b.is_empty() {
            total.checked_sub(1)?
        } else {
            b.parse().ok()?
        };
        (start, end.min(total.checked_sub(1)?))
    };
    (start <= end && start < total).then_some((start, end))
}

fn serve(file: &StoredFile, req: &Request<Bytes>) -> Handled {
    require_customer_key(&file.customer_key_fingerprint, req)?;
    let v = &file.version;
    let total = file.data.len();
    let (status, slice, content_range) = match header_str(req, "range") {
        None => (200, file.data.clone(), None),
        Some(spec) => match parse_range(spec, total) {
            Some((s, e)) => (
                206,
                file.data.slice(s..=e),
                Some(format!("bytes {s}-{e}/{total}")),
            ),
            None => {
                return Err(err(
                    416,
                    "range_not_satisfiable",
                    "Range is not satisfiable",
                ));
            }
        },
    };
    let mut r = respond(status, &v.content_type, slice.clone());
    let h = r.headers_mut();
    let mut put = |k: &str, val: String| {
        h.insert(
            http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(&val).unwrap(),
        );
    };
    put("content-length", slice.len().to_string());
    put("accept-ranges", "bytes".into());
    put("x-bz-file-id", v.file_id.to_string());
    put(
        "x-bz-file-name",
        codec::encode_file_name(&v.file_name).unwrap(),
    );
    put("x-bz-content-sha1", v.content_sha1.to_string());
    put("x-bz-upload-timestamp", v.upload_timestamp.0.to_string());
    for (k, val) in &v.file_info {
        put(
            &format!("x-bz-info-{}", codec::encode_info(k)),
            codec::encode_info(val),
        );
    }
    if let Some(cr) = content_range {
        put("content-range", cr);
    }
    if let Some(disposition) = query_param(req, "b2ContentDisposition") {
        let value = HeaderValue::from_str(&disposition)
            .map_err(|_| bad_request("invalid content disposition"))?;
        h.insert(header::CONTENT_DISPOSITION, value);
    }
    if req.method() == Method::HEAD {
        *r.body_mut() = Bytes::new();
    }
    Ok(r)
}

/// One listing row: a file version, or a delimiter-collapsed folder.
enum Row<'a> {
    File(&'a StoredFile),
    Folder(String),
}

impl Row<'_> {
    fn name(&self) -> &str {
        match self {
            Row::File(f) => &f.version.file_name,
            Row::Folder(n) => n,
        }
    }
}

fn list_files(st: &mut State, req: &Request<Bytes>, versions: bool) -> Handled {
    let v = body_json(req)?;
    let i = bucket_index(st, &v)?;
    let bucket_id = st.buckets[i].bucket_id.as_str();
    let max = v
        .get("maxFileCount")
        .and_then(Value::as_u64)
        .unwrap_or(1000)
        .clamp(1, 10_000) as usize;
    let prefix = v.get("prefix").and_then(Value::as_str).unwrap_or_default();
    let delimiter = v
        .get("delimiter")
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty());
    let start_name = v
        .get("startFileName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let start_id = v.get("startFileId").and_then(Value::as_str);

    // Names ascending, versions newest first within a name.
    let mut files: Vec<&StoredFile> = st
        .files
        .get(bucket_id)
        .map(|f| {
            f.iter()
                .filter(|f| f.version.file_name.starts_with(prefix))
                .collect()
        })
        .unwrap_or_default();
    files.sort_by(|a, b| {
        a.version
            .file_name
            .cmp(&b.version.file_name)
            .then(b.seq.cmp(&a.seq))
    });
    if !versions {
        files.dedup_by(|later, first| later.version.file_name == first.version.file_name);
        files.retain(|file| file.version.action != FileAction::Hide);
    }

    let mut rows: Vec<Row> = Vec::new();
    for f in files {
        let rest = &f.version.file_name[prefix.len()..];
        match delimiter.and_then(|d| rest.find(d).map(|p| p + d.len())) {
            Some(end) => {
                let folder = format!("{prefix}{}", &rest[..end]);
                if !matches!(rows.last(), Some(Row::Folder(n)) if *n == folder) {
                    rows.push(Row::Folder(folder));
                }
            }
            None => rows.push(Row::File(f)),
        }
    }

    let from = match (start_id, start_name) {
        (Some(id), _) => rows
            .iter()
            .position(|r| matches!(r, Row::File(f) if f.version.file_id.as_str() == id)),
        _ => None,
    }
    .or_else(|| {
        let s = start_name?;
        Some(
            rows.iter()
                .position(|r| r.name() >= s)
                .unwrap_or(rows.len()),
        )
    })
    .unwrap_or(0);

    let page = &rows[from..];
    let (shown, rest) = page.split_at(max.min(page.len()));
    let entries: Vec<Value> = shown
        .iter()
        .map(|r| match r {
            Row::File(f) if f.version.action == FileAction::Hide => hide_marker_value(&f.version),
            Row::File(f) => file_wire(&f.version),
            Row::Folder(n) => json!({
                "accountId": ACCOUNT_ID, "action": "folder", "bucketId": bucket_id,
                "contentLength": 0, "contentMd5": null, "contentSha1": null,
                "contentType": null, "fileId": null, "fileInfo": {}, "fileName": n,
                "uploadTimestamp": 0,
            }),
        })
        .collect();
    // The cursor names the first row not yet shown, including a folder boundary.
    let (next_name, next_id) = match rest.first() {
        None => (Value::Null, Value::Null),
        Some(Row::Folder(n)) => (json!(n), Value::Null),
        Some(Row::File(f)) => (
            json!(f.version.file_name),
            json!(f.version.file_id.as_str()),
        ),
    };
    let mut out = json!({"files": entries, "nextFileName": next_name});
    if versions {
        out["nextFileId"] = next_id;
    }
    ok_json(&out)
}

fn get_file_info(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let id = field(&v, "fileId")?;
    let f = st
        .find_file(id)
        .ok_or_else(|| err(404, "not_found", format!("file {id} not found")))?;
    if f.version.action == FileAction::Hide {
        return ok_json(&hide_marker_value(&f.version));
    }
    ok_json(&file_wire(&f.version))
}

fn bucket_lock_enabled(bucket: &Bucket) -> bool {
    bucket
        .file_lock_configuration
        .as_ref()
        .and_then(|envelope| envelope.value.as_ref())
        .and_then(|value| value.get("isFileLockEnabled"))
        .and_then(Value::as_bool)
        == Some(true)
}

fn locked_file_index(st: &State, id: &str, name: &str) -> Result<(String, usize), Reply> {
    let (bucket_id, index) = st
        .files
        .iter()
        .find_map(|(bucket, files)| {
            files
                .iter()
                .position(|file| file.version.file_id.as_str() == id)
                .map(|index| (bucket.clone(), index))
        })
        .ok_or_else(|| err(404, "not_found", "file not found"))?;
    let file = &st.files[&bucket_id][index];
    if file.version.file_name != name {
        return Err(bad_request("fileName does not match fileId"));
    }
    if file.version.action == FileAction::Hide {
        return Err(err(
            405,
            "method_not_allowed",
            "hide markers cannot be locked",
        ));
    }
    let bucket = st
        .bucket_by_id(&bucket_id)
        .ok_or_else(|| bad_request("bucket not found"))?;
    if !bucket_lock_enabled(&st.buckets[bucket]) {
        return Err(bad_request("Object Lock is not enabled"));
    }
    Ok((bucket_id, index))
}

fn update_file_retention(st: &mut State, req: &Request<Bytes>) -> Handled {
    let body = body_json(req)?;
    let id = field(&body, "fileId")?;
    let name = field(&body, "fileName")?;
    let (bucket_id, index) = locked_file_index(st, id, name)?;
    let file = &st.files[&bucket_id][index];
    let setting = body
        .get("fileRetention")
        .and_then(Value::as_object)
        .ok_or_else(|| bad_request("invalid fileRetention"))?;
    let mode = setting
        .get("mode")
        .ok_or_else(|| bad_request("missing retention mode"))?;
    let until = setting
        .get("retainUntilTimestamp")
        .ok_or_else(|| bad_request("missing retention timestamp"))?;
    let next = if mode.is_null() && until.is_null() {
        None
    } else {
        let mode = mode
            .as_str()
            .filter(|m| matches!(*m, "governance" | "compliance"))
            .ok_or_else(|| bad_request("invalid retention mode"))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let until = until
            .as_i64()
            .filter(|value| {
                u128::try_from(*value).is_ok_and(|until| retention_is_active(until, now))
            })
            .ok_or_else(|| bad_request("retention timestamp must be in the future"))?;
        Some(json!({"mode":mode,"retainUntilTimestamp":until}))
    };
    let previous = file
        .version
        .file_retention
        .as_deref()
        .and_then(|e| e.value.as_ref());
    if let Some(old) = previous {
        let old_mode = old.get("mode").and_then(Value::as_str).unwrap_or("");
        let old_until = old
            .get("retainUntilTimestamp")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let next_mode = next
            .as_ref()
            .and_then(|v| v.get("mode"))
            .and_then(Value::as_str);
        let next_until = next
            .as_ref()
            .and_then(|v| v.get("retainUntilTimestamp"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let reduced = next_until < old_until || next_mode.is_none();
        if old_mode == "compliance" && (reduced || next_mode != Some("compliance")) {
            return Err(err(
                403,
                "access_denied",
                "compliance retention cannot be shortened or removed",
            ));
        }
        if old_mode == "governance"
            && (reduced || next_mode == Some("compliance"))
            && body.get("bypassGovernance").and_then(Value::as_bool) != Some(true)
        {
            return Err(bad_request("governance bypass required"));
        }
    }
    st.files.get_mut(&bucket_id).unwrap()[index]
        .version
        .file_retention = Some(Box::new(crate::types::bucket::ReadAuthorized {
        is_client_authorized_to_read: true,
        value: next.clone(),
    }));
    ok_json(
        &json!({"fileId":id,"fileName":name,"fileRetention":{"isClientAuthorizedToRead":true,"value":next}}),
    )
}

fn update_file_legal_hold(st: &mut State, req: &Request<Bytes>) -> Handled {
    let body = body_json(req)?;
    let id = field(&body, "fileId")?;
    let name = field(&body, "fileName")?;
    let (bucket_id, index) = locked_file_index(st, id, name)?;
    let hold = field(&body, "legalHold")?;
    if !matches!(hold, "on" | "off") {
        return Err(bad_request("invalid legalHold"));
    }
    st.files.get_mut(&bucket_id).unwrap()[index]
        .version
        .legal_hold = Some(Box::new(crate::types::bucket::ReadAuthorized {
        is_client_authorized_to_read: true,
        value: Some(json!(hold)),
    }));
    ok_json(&json!({"fileId":id,"fileName":name,"legalHold":hold}))
}

fn delete_file_version(st: &mut State, req: &Request<Bytes>) -> Handled {
    let v = body_json(req)?;
    let id = field(&v, "fileId")?;
    let name = field(&v, "fileName")?;
    for files in st.files.values_mut() {
        if let Some(i) = files.iter().position(|f| f.version.file_id.as_str() == id) {
            if files[i].version.file_name != name {
                return Err(bad_request("fileName does not match fileId"));
            }
            let version = &files[i].version;
            if version
                .legal_hold
                .as_deref()
                .and_then(|value| value.value.as_ref())
                .and_then(Value::as_str)
                == Some("on")
            {
                return Err(err(401, "access_denied", "legal hold prevents deletion"));
            }
            if let Some(retention) = version
                .file_retention
                .as_deref()
                .and_then(|value| value.value.as_ref())
            {
                let mode = retention.get("mode").and_then(Value::as_str);
                let until = retention
                    .get("retainUntilTimestamp")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                if retention_is_active(u128::from(until), now) {
                    if mode == Some("compliance") {
                        return Err(err(
                            401,
                            "access_denied",
                            "compliance retention prevents deletion",
                        ));
                    }
                    if mode == Some("governance")
                        && v.get("bypassGovernance").and_then(Value::as_bool) != Some(true)
                    {
                        return Err(err(401, "access_denied", "governance bypass required"));
                    }
                }
            }
            files.remove(i);
            return ok_json(&json!({"fileId": id, "fileName": name}));
        }
    }
    Err(err(404, "not_found", format!("file {id} not found")))
}

#[cfg(test)]
#[path = "simulator_tests.rs"]
mod tests;
