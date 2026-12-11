//! Bucket event notification rules and webhook targets.
//!
//! Setting rules replaces the entire list; an empty list clears it. Secrets and header values
//! are exposed only for explicit wire serialization and are redacted from diagnostics. The
//! service manages suspension; a suspended rule can be deleted but cannot be edited.
use crate::secret::Secret;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// An event type; unknown service values are retained.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NotificationEvent {
    /// A file was uploaded.
    ObjectCreatedUpload,
    /// A service event not otherwise known to this SDK.
    Other(String),
}
impl NotificationEvent {
    fn as_str(&self) -> &str {
        match self {
            Self::ObjectCreatedUpload => "b2:ObjectCreated:Upload",
            Self::Other(value) => value,
        }
    }
}
impl Serialize for NotificationEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for NotificationEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(if value == "b2:ObjectCreated:Upload" {
            Self::ObjectCreatedUpload
        } else {
            Self::Other(value)
        })
    }
}
fn serialize_secret<S: Serializer>(
    secret: &Secret<String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(secret.expose())
}
fn deserialize_secret<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Secret<String>, D::Error> {
    String::deserialize(deserializer).map(Secret::new)
}
fn serialize_optional_secret<S: Serializer>(
    secret: &Option<Secret<String>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match secret {
        Some(value) => serializer.serialize_some(value.expose()),
        None => serializer.serialize_none(),
    }
}
fn deserialize_optional_secret<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Secret<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(|value| value.map(Secret::new))
}

/// A webhook header. Its value is a secret and is redacted in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CustomHeader {
    name: String,
    #[serde(
        serialize_with = "serialize_secret",
        deserialize_with = "deserialize_secret"
    )]
    value: Secret<String>,
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, serde_json::Value>,
}
impl fmt::Debug for CustomHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomHeader")
            .field("name", &self.name)
            .field("value", &self.value)
            .finish()
    }
}
impl CustomHeader {
    /// Construct a header with a sensitive value.
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: Secret::new(value.into()),
            extra: Default::default(),
        }
    }
    /// Return the header name.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Return the redacting value wrapper; call `expose` deliberately to access it.
    pub fn value(&self) -> &Secret<String> {
        &self.value
    }
}
/// A webhook target. The URL, signing secret, and header values are hidden in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct WebhookTarget {
    url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_headers: Option<Vec<CustomHeader>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_secret",
        deserialize_with = "deserialize_optional_secret"
    )]
    hmac_sha256_signing_secret: Option<Secret<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_events_per_batch: Option<u32>,
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, serde_json::Value>,
}
impl fmt::Debug for WebhookTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookTarget")
            .field("url", &"[REDACTED]")
            .field("custom_headers", &self.custom_headers)
            .field(
                "hmac_sha256_signing_secret",
                &self.hmac_sha256_signing_secret,
            )
            .field("max_events_per_batch", &self.max_events_per_batch)
            .finish()
    }
}
impl WebhookTarget {
    /// Construct a webhook destination.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            custom_headers: None,
            hmac_sha256_signing_secret: None,
            max_events_per_batch: None,
            extra: Default::default(),
        }
    }
    /// Set custom headers, whose values are secret.
    ///
    /// ```
    /// # use b2_sdk::buckets::notifications::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: WebhookTarget, value: Vec<CustomHeader>) {
    /// let options = options.with_custom_headers(value);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_custom_headers(mut self, value: Vec<CustomHeader>) -> Self {
        self.custom_headers = Some(value);
        self
    }
    /// Set the webhook signing secret.
    ///
    /// ```
    /// # use b2_sdk::buckets::notifications::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: WebhookTarget, value: impl Into<String>) {
    /// let options = options.with_signing_secret(value);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_signing_secret(mut self, value: impl Into<String>) -> Self {
        self.hmac_sha256_signing_secret = Some(Secret::new(value.into()));
        self
    }
    /// Set the service batch size.
    ///
    /// ```
    /// # use b2_sdk::buckets::notifications::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: WebhookTarget, value: u32) {
    /// let options = options.with_max_events_per_batch(value);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_max_events_per_batch(mut self, value: u32) -> Self {
        self.max_events_per_batch = Some(value);
        self
    }
    /// Return the URL. It may contain sensitive query data.
    pub fn url(&self) -> &str {
        &self.url
    }
    /// Return the custom headers, when present.
    ///
    /// ```
    /// # use b2_sdk::buckets::notifications::WebhookTarget;
    /// # fn inspect(value: &WebhookTarget) {
    /// let field = value.custom_headers();
    /// # let _ = field;
    /// # }
    /// ```
    pub fn custom_headers(&self) -> Option<&[CustomHeader]> {
        self.custom_headers.as_deref()
    }
    /// Return the redacting signing-secret wrapper, when present.
    ///
    /// ```
    /// # use b2_sdk::buckets::notifications::WebhookTarget;
    /// # fn inspect(value: &WebhookTarget) {
    /// let field = value.signing_secret();
    /// # let _ = field;
    /// # }
    /// ```
    pub fn signing_secret(&self) -> Option<&Secret<String>> {
        self.hmac_sha256_signing_secret.as_ref()
    }
    /// Return the batch size, when present.
    ///
    /// ```
    /// # use b2_sdk::buckets::notifications::WebhookTarget;
    /// # fn inspect(value: &WebhookTarget) {
    /// let field = value.max_events_per_batch();
    /// # let _ = field;
    /// # }
    /// ```
    pub fn max_events_per_batch(&self) -> Option<u32> {
        self.max_events_per_batch
    }
}
/// An unknown target, retained without discarding fields during read–modify–write.
#[derive(Clone, PartialEq, Eq)]
pub struct UnknownTarget {
    raw: serde_json::Value,
}
impl UnknownTarget {
    /// Construct an unknown target using its service type name.
    pub fn new(target_type: impl Into<String>) -> Self {
        Self {
            raw: serde_json::json!({"targetType": target_type.into()}),
        }
    }
    /// Return the target's service type name.
    pub fn target_type(&self) -> &str {
        self.raw["targetType"]
            .as_str()
            .expect("validated target type")
    }
    /// Return the raw fields; they may contain secrets and must not be logged.
    pub fn raw(&self) -> &serde_json::Value {
        &self.raw
    }
}
impl fmt::Debug for UnknownTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UnknownTarget([REDACTED])")
    }
}
/// A notification target. Unknown types and their fields are preserved.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NotificationTarget {
    /// A webhook destination.
    Webhook(WebhookTarget),
    /// A target type not known to this SDK.
    Other(UnknownTarget),
}
impl fmt::Debug for NotificationTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Webhook(target) => f.debug_tuple("Webhook").field(target).finish(),
            Self::Other(_) => f.write_str("Other([REDACTED])"),
        }
    }
}
impl Serialize for NotificationTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error as _;
        let mut value = match self {
            Self::Webhook(target) => serde_json::to_value(target).map_err(S::Error::custom)?,
            Self::Other(target) => target.raw.clone(),
        };
        let target_type = match self {
            Self::Webhook(_) => "webhook",
            Self::Other(target) => target.target_type(),
        };
        value["targetType"] = target_type.into();
        value.serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for NotificationTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let mut value = serde_json::Value::deserialize(deserializer)?;
        let target_type = value
            .get("targetType")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| D::Error::custom("missing targetType"))?;
        if target_type == "webhook" {
            value
                .as_object_mut()
                .expect("target is an object")
                .remove("targetType");
            serde_json::from_value(value)
                .map(Self::Webhook)
                .map_err(D::Error::custom)
        } else {
            Ok(Self::Other(UnknownTarget { raw: value }))
        }
    }
}
/// One notification rule. Suspension is service-managed and never written back.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct NotificationRule {
    /// Rule name.
    pub name: String,
    /// Event types.
    pub event_types: Vec<NotificationEvent>,
    /// Whether delivery is enabled.
    pub is_enabled: bool,
    /// Prefix to match; empty matches all object names.
    pub object_name_prefix: String,
    /// Destination settings.
    pub target_configuration: NotificationTarget,
    /// Whether the service has suspended this rule.
    #[serde(default, skip_serializing)]
    pub is_suspended: bool,
    /// Service-provided suspension reason.
    #[serde(default, skip_serializing)]
    pub suspension_reason: Option<String>,
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, serde_json::Value>,
}
impl fmt::Debug for NotificationRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationRule")
            .field("name", &self.name)
            .field("event_types", &self.event_types)
            .field("is_enabled", &self.is_enabled)
            .field("object_name_prefix", &self.object_name_prefix)
            .field("target_configuration", &self.target_configuration)
            .field("is_suspended", &self.is_suspended)
            .field(
                "suspension_reason",
                &self.suspension_reason.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}
impl NotificationRule {
    /// Construct an enabled rule matching all object names.
    pub fn new(
        name: impl Into<String>,
        events: Vec<NotificationEvent>,
        target: NotificationTarget,
    ) -> Self {
        Self {
            name: name.into(),
            event_types: events,
            is_enabled: true,
            object_name_prefix: String::new(),
            target_configuration: target,
            is_suspended: false,
            suspension_reason: None,
            extra: Default::default(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuleResponse {
    event_notification_rules: Vec<NotificationRule>,
}
impl crate::buckets::BucketsClient {
    /// Read all notification rules for a bucket. The service may return signing secrets and
    /// header values; the returned wrappers redact them from diagnostics.
    pub async fn notification_rules(
        &self,
        bucket_id: &crate::types::BucketId,
    ) -> Result<Vec<NotificationRule>, crate::error::Error> {
        let encoded = crate::codec::encode_info(bucket_id.as_str()).replace("%20", "+");
        let path = format!("b2_get_bucket_notification_rules?bucketId={encoded}");
        let response = self
            .client
            .get_api(&path)
            .await
            .map_err(crate::error::Error::without_sensitive_details)?;
        if !response.status().is_success() {
            return Err(
                crate::error::Error::from_api_response(&response).without_sensitive_details()
            );
        }
        serde_json::from_slice::<RuleResponse>(response.body())
            .map(|body| body.event_notification_rules)
            .map_err(|_| crate::error::Error::serialization("invalid notification response"))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SetBody<'a> {
    bucket_id: &'a crate::types::BucketId,
    event_notification_rules: &'a [NotificationRule],
}
impl crate::buckets::BucketsClient {
    /// Replace the entire rule set. An empty vector clears all notification rules. The caller is
    /// responsible for coordinating with other processes to avoid losing concurrent updates.
    pub async fn set_notification_rules(
        &self,
        bucket_id: &crate::types::BucketId,
        rules: Vec<NotificationRule>,
    ) -> Result<Vec<NotificationRule>, crate::error::Error> {
        let mut names = std::collections::HashSet::new();
        if rules
            .iter()
            .any(|rule| rule.name.is_empty() || !names.insert(&rule.name))
        {
            return Err(crate::error::Error::invalid_config(
                "notification rule names must be nonempty and unique",
            ));
        }
        let body = serde_json::to_vec(&SetBody {
            bucket_id,
            event_notification_rules: &rules,
        })
        .map_err(|_| crate::error::Error::serialization("encoding notification rules"))?;
        let response = self
            .client
            .send_api("b2_set_bucket_notification_rules", bytes::Bytes::from(body))
            .await
            .map_err(crate::error::Error::without_sensitive_details)?;
        if !response.status().is_success() {
            return Err(
                crate::error::Error::from_api_response(&response).without_sensitive_details()
            );
        }
        serde_json::from_slice::<RuleResponse>(response.body())
            .map(|body| body.event_notification_rules)
            .map_err(|_| crate::error::Error::serialization("invalid notification response"))
    }
}

type BucketLocks = std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>;
fn locks() -> &'static std::sync::Mutex<BucketLocks> {
    static LOCKS: std::sync::OnceLock<std::sync::Mutex<BucketLocks>> = std::sync::OnceLock::new();
    LOCKS.get_or_init(|| std::sync::Mutex::new(BucketLocks::new()))
}
struct LockLease {
    key: String,
    lock: std::sync::Arc<tokio::sync::Mutex<()>>,
}
impl LockLease {
    fn acquire(key: &str) -> Self {
        let mut map = locks().lock().unwrap_or_else(|error| error.into_inner());
        let lock = map
            .entry(key.to_owned())
            .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        Self {
            key: key.to_owned(),
            lock,
        }
    }
}
impl Drop for LockLease {
    fn drop(&mut self) {
        let mut map = locks().lock().unwrap_or_else(|error| error.into_inner());
        if std::sync::Arc::strong_count(&self.lock) == 2
            && map
                .get(&self.key)
                .is_some_and(|entry| std::sync::Arc::ptr_eq(entry, &self.lock))
        {
            map.remove(&self.key);
        }
    }
}
/// Error from a notification read–modify–write operation.
#[derive(Debug)]
#[non_exhaustive]
pub enum NotificationUpdateError<E> {
    /// The SDK read or write failed.
    Sdk(crate::error::Error),
    /// The caller's closure refused the update; no write was sent.
    Callback(E),
}
impl<E: fmt::Display> fmt::Display for NotificationUpdateError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sdk(error) => write!(f, "{error}"),
            Self::Callback(error) => write!(f, "notification update callback failed: {error}"),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for NotificationUpdateError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sdk(error) => Some(error),
            Self::Callback(error) => Some(error),
        }
    }
}
impl crate::buckets::BucketsClient {
    /// Read, modify and replace a bucket's rules. The synchronous closure may return an error to
    /// abort without a write. Calls for the same bucket are serialized across clients in this
    /// process, but other processes are not coordinated: a stale replace-all write can lose rules.
    /// A stalled network call holds the per-bucket lock until completion or cancellation.
    pub async fn update_rules<E: Send, F>(
        &self,
        bucket_id: &crate::types::BucketId,
        update: F,
    ) -> Result<Vec<NotificationRule>, NotificationUpdateError<E>>
    where
        F: FnOnce(&mut Vec<NotificationRule>) -> Result<(), E> + Send,
    {
        let lease = LockLease::acquire(bucket_id.as_str());
        let _guard = lease.lock.lock().await;
        let mut rules = self
            .notification_rules(bucket_id)
            .await
            .map_err(NotificationUpdateError::Sdk)?;
        update(&mut rules).map_err(NotificationUpdateError::Callback)?;
        self.set_notification_rules(bucket_id, rules)
            .await
            .map_err(NotificationUpdateError::Sdk)
    }
}

#[cfg(test)]
#[path = "notifications_tests.rs"]
mod tests;
