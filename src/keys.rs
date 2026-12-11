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
    bucket_ids: Option<Vec<BucketId>>,
    name_prefix: Option<String>,
    lifetime_seconds: Option<u64>,
}

/// Builder for application-key creation options.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CreateKeyOptionsBuilder {
    capabilities: Vec<Capability>,
    bucket_ids: Option<Vec<BucketId>>,
    name_prefix: Option<String>,
    lifetime: Option<Duration>,
}

impl CreateKeyOptions {
    /// Begin building options with the requested capabilities.
    pub fn builder(capabilities: Vec<Capability>) -> CreateKeyOptionsBuilder {
        CreateKeyOptionsBuilder {
            capabilities,
            bucket_ids: None,
            name_prefix: None,
            lifetime: None,
        }
    }
}
impl CreateKeyOptionsBuilder {
    /// Restrict the key to one bucket.
    ///
    /// ```
    /// # use b2_sdk::keys::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CreateKeyOptionsBuilder, id: BucketId) {
    /// let options = options.with_bucket_id(id);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_bucket_id(mut self, id: BucketId) -> Self {
        self.bucket_ids = Some(vec![id]);
        self
    }
    /// Restrict the key to explicit bucket IDs. Multi-bucket keys work only with the v4 Native API.
    ///
    /// ```
    /// # use b2_sdk::keys::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CreateKeyOptionsBuilder, ids: Vec<BucketId>) {
    /// let options = options.with_bucket_ids(ids);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_bucket_ids(mut self, ids: Vec<BucketId>) -> Self {
        self.bucket_ids = Some(ids);
        self
    }
    /// Restrict the key to file names starting with a prefix.
    ///
    /// ```
    /// # use b2_sdk::keys::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CreateKeyOptionsBuilder, prefix: impl Into<String>) {
    /// let options = options.with_name_prefix(prefix);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_name_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.name_prefix = Some(prefix.into());
        self
    }
    /// Set a key lifetime; zero means no expiry.
    ///
    /// ```
    /// # use b2_sdk::keys::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CreateKeyOptionsBuilder, lifetime: Duration) {
    /// let options = options.with_lifetime(lifetime);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_lifetime(mut self, lifetime: Duration) -> Self {
        self.lifetime = Some(lifetime);
        self
    }
    /// Validate and build the options before sending any request.
    pub fn build(self) -> Result<CreateKeyOptions, Error> {
        if self.name_prefix.is_some() && self.bucket_ids.is_none() {
            return Err(Error::invalid_config("a name prefix requires a bucket"));
        }
        if let Some(ids) = &self.bucket_ids {
            let mut seen = std::collections::HashSet::new();
            if ids.is_empty() || ids.iter().any(|id| !seen.insert(id)) {
                return Err(Error::invalid_config(
                    "bucket scope must be non-empty and contain no duplicate IDs",
                ));
            }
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
            bucket_ids: self.bucket_ids,
            name_prefix: self.name_prefix,
            lifetime_seconds,
        })
    }
}

/// Metadata returned when listing or creating an application key.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Key {
    /// The key ID, usable for deletion.
    pub application_key_id: ApplicationKeyId,
    /// The key name.
    pub key_name: String,
    /// Capabilities granted to the key.
    pub capabilities: Vec<Capability>,
    /// Expiry in milliseconds since Unix epoch, absent for a non-expiring key.
    pub expiration_timestamp: Option<B2TimestampMillis>,
    /// Bucket scope for legacy single-bucket keys.
    pub bucket_id: Option<BucketId>,
    /// The complete bucket scope; empty means account-wide access.
    pub bucket_ids: Vec<BucketId>,
    /// Optional file name prefix restriction.
    pub name_prefix: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyWire {
    application_key_id: ApplicationKeyId,
    key_name: String,
    capabilities: Vec<Capability>,
    #[serde(default, deserialize_with = "expiry")]
    expiration_timestamp: Option<B2TimestampMillis>,
    #[serde(default)]
    bucket_id: Option<String>,
    #[serde(default)]
    bucket_ids: Option<Vec<BucketId>>,
    #[serde(default)]
    name_prefix: Option<String>,
}
impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = KeyWire::deserialize(deserializer)?;
        let legacy = wire
            .bucket_id
            .filter(|id| !id.is_empty())
            .map(BucketId::new)
            .transpose()
            .map_err(serde::de::Error::custom)?;
        let ids = wire
            .bucket_ids
            .filter(|ids| !ids.is_empty())
            .unwrap_or_else(|| legacy.iter().cloned().collect());
        let bucket_id = if ids.len() == 1 {
            ids.first().cloned()
        } else {
            None
        };
        Ok(Key {
            application_key_id: wire.application_key_id,
            key_name: wire.key_name,
            capabilities: wire.capabilities,
            expiration_timestamp: wire.expiration_timestamp,
            bucket_id,
            bucket_ids: ids,
            name_prefix: wire.name_prefix,
        })
    }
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
    bucket_ids: Option<&'a [BucketId]>,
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
            seen: Default::default(),
        };
        Ok(crate::listing::paginate(state, |mut state| async move {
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
            let next_cursor = page
                .next_application_key_id
                .filter(|cursor| !cursor.is_empty());
            crate::listing::check_cursor(
                &mut state.seen,
                next_cursor.clone(),
                "key listing cursor did not advance",
            )?;
            state.cursor = next_cursor;
            let done = state.cursor.is_none();
            Ok((state, page.keys.into(), done))
        }))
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
        let ids = options.bucket_ids.as_deref();
        let bucket_id = ids.and_then(|scope| (scope.len() == 1).then(|| &scope[0]));
        let bucket_ids = ids.filter(|scope| scope.len() > 1);
        let version = if bucket_ids.is_some() { 4 } else { 3 };
        let body = CreateBody {
            account_id: &account_id,
            key_name: name,
            capabilities: &options.capabilities,
            bucket_id,
            bucket_ids,
            name_prefix: options.name_prefix.as_deref(),
            valid_duration_in_seconds: options.lifetime_seconds,
        };
        let encoded = serde_json::to_vec(&body)
            .map_err(|_| Error::serialization("encoding key creation request"))?;
        let response = self
            .client
            .send_api_versioned(version, "b2_create_key", Bytes::from(encoded))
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
    seen: std::collections::HashSet<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListPage {
    keys: Vec<Key>,
    next_application_key_id: Option<String>,
}
