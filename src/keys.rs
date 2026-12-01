//! Application-key creation and management.
use crate::Secret;
use crate::client::Client;
use crate::error::Error;
use crate::types::{ApplicationKeyId, B2TimestampMillis, BucketId, Capability};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Options for creating an application key.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CreateKeyOptions {
    capabilities: Vec<Capability>,
    bucket_id: Option<BucketId>,
    name_prefix: Option<String>,
    lifetime_seconds: Option<u64>,
}

/// Builder for application-key creation options.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CreateKeyOptionsBuilder {
    capabilities: Vec<Capability>,
    bucket_id: Option<BucketId>,
    name_prefix: Option<String>,
    lifetime: Option<Duration>,
}

impl CreateKeyOptions {
    /// Begin building options with the requested capabilities.
    pub fn builder(capabilities: Vec<Capability>) -> CreateKeyOptionsBuilder {
        CreateKeyOptionsBuilder {
            capabilities,
            bucket_id: None,
            name_prefix: None,
            lifetime: None,
        }
    }
}
impl CreateKeyOptionsBuilder {
    /// Restrict the key to one bucket.
    pub fn bucket_id(mut self, id: BucketId) -> Self {
        self.bucket_id = Some(id);
        self
    }
    /// Restrict the key to file names starting with a prefix.
    pub fn name_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.name_prefix = Some(prefix.into());
        self
    }
    /// Set a key lifetime; zero means no expiry.
    pub fn lifetime(mut self, lifetime: Duration) -> Self {
        self.lifetime = Some(lifetime);
        self
    }
    /// Validate and build the options before sending any request.
    pub fn build(self) -> Result<CreateKeyOptions, Error> {
        if self.name_prefix.is_some() && self.bucket_id.is_none() {
            return Err(Error::invalid_config("a name prefix requires a bucket"));
        }
        let lifetime_seconds = match self.lifetime {
            None | Some(Duration::ZERO) => None,
            Some(d) if d.as_secs() >= 1 && d < Duration::from_secs(86_400_000) => Some(d.as_secs()),
            Some(_) => {
                return Err(Error::invalid_config(
                    "key lifetime must be at least one second and less than 1000 days",
                ));
            }
        };
        Ok(CreateKeyOptions {
            capabilities: self.capabilities,
            bucket_id: self.bucket_id,
            name_prefix: self.name_prefix,
            lifetime_seconds,
        })
    }
}

/// Metadata returned when listing or creating an application key.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Key {
    /// The key ID, usable for deletion.
    pub application_key_id: ApplicationKeyId,
    /// The key name.
    pub key_name: String,
    /// Capabilities granted to the key.
    pub capabilities: Vec<Capability>,
    /// Expiry in milliseconds since Unix epoch, absent for a non-expiring key.
    #[serde(default, deserialize_with = "expiry")]
    pub expiration_timestamp: Option<B2TimestampMillis>,
    /// Bucket scope for legacy single-bucket keys.
    #[serde(default)]
    pub bucket_id: Option<BucketId>,
    /// Optional file name prefix restriction.
    #[serde(default)]
    pub name_prefix: Option<String>,
}
fn expiry<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<B2TimestampMillis>, D::Error> {
    Ok(Option::<i64>::deserialize(d)?
        .filter(|v| *v != 0)
        .map(B2TimestampMillis))
}

/// A created key and the one-time, redacted secret.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CreatedKey {
    /// Metadata that may also be obtained from a listing.
    pub key: Key,
    /// The secret, available only at creation.
    pub application_key: Secret<String>,
}
impl std::fmt::Display for CreatedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "CreatedKey({}, {})",
            self.key.application_key_id, self.application_key
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatedWire {
    #[serde(flatten)]
    key: Key,
    application_key: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody<'a> {
    account_id: &'a crate::types::AccountId,
    key_name: &'a str,
    capabilities: &'a [Capability],
    #[serde(skip_serializing_if = "Option::is_none")]
    bucket_id: Option<&'a BucketId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name_prefix: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    valid_duration_in_seconds: Option<u64>,
}

/// Application-key operations over a shared client session.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct KeysClient {
    client: Client,
}
impl KeysClient {
    pub(crate) fn new(client: Client) -> Self {
        Self { client }
    }
    /// Lazily list keys, following each cursor until the final batch is returned.
    pub fn list(
        &self,
        page_size: Option<u32>,
    ) -> Result<impl futures_util::Stream<Item = Result<Key, Error>> + Send + 'static, Error> {
        let size = page_size.unwrap_or(1000);
        if size == 0 {
            return Err(Error::invalid_config("key page size must be positive"));
        }
        let state = ListState {
            client: self.client.clone(),
            size: size.min(10_000),
            cursor: None,
            done: false,
            pending: std::collections::VecDeque::new(),
        };
        Ok(futures_util::stream::try_unfold(
            state,
            |mut state| async move {
                loop {
                    if let Some(key) = state.pending.pop_front() {
                        return Ok(Some((key, state)));
                    }
                    if state.done {
                        return Ok(None);
                    }
                    let mut body = serde_json::json!({"accountId": state.client.account_id(), "maxKeyCount": state.size});
                    if let Some(cursor) = &state.cursor {
                        body["startApplicationKeyId"] = serde_json::Value::String(cursor.clone());
                    }
                    let bytes = serde_json::to_vec(&body)
                        .map_err(|_| Error::serialization("encoding key listing request"))?;
                    let response = state
                        .client
                        .send_api("b2_list_keys", Bytes::from(bytes))
                        .await?;
                    if !response.status().is_success() {
                        return Err(Error::from_api_response(&response));
                    }
                    let page: ListPage = serde_json::from_slice(response.body())
                        .map_err(|_| Error::serialization("parsing key listing response"))?;
                    state.cursor = page
                        .next_application_key_id
                        .filter(|cursor| !cursor.is_empty());
                    state.done = state.cursor.is_none();
                    state.pending = page.keys.into();
                }
            },
        ))
    }

    /// Revoke a key and return its metadata.
    pub async fn delete(&self, id: &ApplicationKeyId) -> Result<Key, Error> {
        let body = serde_json::to_vec(&serde_json::json!({"applicationKeyId": id}))
            .map_err(|_| Error::serialization("encoding key deletion request"))?;
        let response = self
            .client
            .send_api("b2_delete_key", Bytes::from(body))
            .await?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response));
        }
        serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing key deletion response"))
    }

    /// Create a key and return its secret once.
    pub async fn create(&self, name: &str, options: CreateKeyOptions) -> Result<CreatedKey, Error> {
        let account_id = self.client.account_id();
        let body = CreateBody {
            account_id: &account_id,
            key_name: name,
            capabilities: &options.capabilities,
            bucket_id: options.bucket_id.as_ref(),
            name_prefix: options.name_prefix.as_deref(),
            valid_duration_in_seconds: options.lifetime_seconds,
        };
        let encoded = serde_json::to_vec(&body)
            .map_err(|_| Error::serialization("encoding key creation request"))?;
        let response = self
            .client
            .send_api_versioned(3, "b2_create_key", Bytes::from(encoded))
            .await?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response));
        }
        let wire: CreatedWire = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing key creation response"))?;
        Ok(CreatedKey {
            key: wire.key,
            application_key: Secret::new(wire.application_key),
        })
    }
}

struct ListState {
    client: Client,
    size: u32,
    cursor: Option<String>,
    done: bool,
    pending: std::collections::VecDeque<Key>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListPage {
    keys: Vec<Key>,
    next_application_key_id: Option<String>,
}
