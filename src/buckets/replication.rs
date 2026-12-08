//! Bucket replication configuration. Key IDs are supplied by the caller and not validated by
//! the SDK. A partial update uses an optimistic revision to avoid losing concurrent changes.
//! [B2 documentation](https://help.backblaze.com/hc/en-us/articles/13721894992155-Cloud-Replication-FAQ)
//! describes the current limit of two replication rules per bucket.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Source and destination settings. An absent side is omitted from requests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ReplicationConfiguration {
    /// Source configuration, when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_replication_source: Option<ReplicationSource>,
    /// Destination configuration, when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_replication_destination: Option<ReplicationDestination>,
}
impl ReplicationConfiguration {
    /// Construct a configuration from its optional sides.
    pub fn new(
        source: Option<ReplicationSource>,
        destination: Option<ReplicationDestination>,
    ) -> Self {
        Self {
            as_replication_source: source,
            as_replication_destination: destination,
        }
    }
}
/// Rules and key identifying the source of replication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ReplicationSource {
    /// Source application key ID.
    pub source_application_key_id: String,
    /// Rules to apply to source files.
    pub replication_rules: Vec<ReplicationRule>,
}
impl ReplicationSource {
    /// Construct source settings using a key ID and rules.
    pub fn new(key_id: impl Into<String>, rules: Vec<ReplicationRule>) -> Self {
        Self {
            source_application_key_id: key_id.into(),
            replication_rules: rules,
        }
    }
}
/// Destination key IDs indexed by source key ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ReplicationDestination {
    /// Mapping of source to destination application key IDs.
    pub source_to_destination_key_mapping: BTreeMap<String, String>,
}
impl ReplicationDestination {
    /// Construct destination settings from a key mapping.
    pub fn new(mapping: BTreeMap<String, String>) -> Self {
        Self {
            source_to_destination_key_mapping: mapping,
        }
    }
}
/// A replication rule. New rules are enabled at priority 128 and match all files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ReplicationRule {
    /// Rule name.
    pub replication_rule_name: String,
    /// Destination bucket ID.
    pub destination_bucket_id: String,
    /// File name prefix; an empty prefix matches all files.
    #[serde(default)]
    pub file_name_prefix: String,
    /// Whether to include existing files.
    #[serde(default)]
    pub include_existing_files: bool,
    /// Whether this rule is enabled.
    #[serde(default)]
    pub is_enabled: bool,
    /// Priority; absent response values decode to zero.
    #[serde(default)]
    pub priority: u32,
}
impl ReplicationRule {
    /// Construct an enabled rule for a destination bucket.
    pub fn new(name: impl Into<String>, destination: impl Into<String>) -> Self {
        Self {
            replication_rule_name: name.into(),
            destination_bucket_id: destination.into(),
            file_name_prefix: String::new(),
            include_existing_files: false,
            is_enabled: true,
            priority: 128,
        }
    }
}

pub(super) fn validate_configuration(
    raw: Option<&serde_json::Value>,
) -> Result<(), crate::error::Error> {
    let Some(raw) = raw else {
        return Ok(());
    };
    let config: ReplicationConfiguration = serde_json::from_value(raw.clone())
        .map_err(|_| crate::error::Error::invalid_config("invalid replication configuration"))?;
    let source_empty = config
        .as_replication_source
        .as_ref()
        .is_none_or(|s| s.source_application_key_id.is_empty() && s.replication_rules.is_empty());
    if source_empty && config.as_replication_destination.is_none() {
        return Err(crate::error::Error::invalid_config(
            "empty replication configuration",
        ));
    }
    if config
        .as_replication_destination
        .as_ref()
        .is_some_and(|destination| destination.source_to_destination_key_mapping.is_empty())
    {
        return Err(crate::error::Error::invalid_config(
            "empty replication destination mapping is unsupported",
        ));
    }
    if let Some(source) = config.as_replication_source
        && (source.replication_rules.len() > 2
            || source
                .replication_rules
                .iter()
                .any(|r| r.replication_rule_name.is_empty() || r.destination_bucket_id.is_empty()))
    {
        return Err(crate::error::Error::invalid_config(
            "invalid replication rules",
        ));
    }
    Ok(())
}

impl crate::buckets::BucketCreate {
    /// Set replication using typed configuration; validation occurs before create.
    pub fn with_replication_configuration(
        mut self,
        config: ReplicationConfiguration,
    ) -> Result<Self, crate::error::Error> {
        self.replication_configuration = Some(serde_json::to_value(config).map_err(|_| {
            crate::error::Error::serialization("encoding replication configuration")
        })?);
        Ok(self)
    }
}
impl crate::buckets::BucketUpdate {
    /// Set replication using typed configuration; a partial update preserves the other side.
    pub fn with_replication_configuration(
        mut self,
        config: ReplicationConfiguration,
    ) -> Result<Self, crate::error::Error> {
        self.replication_configuration = Some(serde_json::to_value(config).map_err(|_| {
            crate::error::Error::serialization("encoding replication configuration")
        })?);
        Ok(self)
    }
}

impl crate::buckets::BucketsClient {
    pub(super) async fn merge_replication(
        &self,
        id: &crate::types::BucketId,
        update: &mut crate::buckets::BucketUpdate,
    ) -> Result<(), crate::error::Error> {
        use crate::error::{Error, ErrorKind};
        let Some(config) = update.replication_configuration.as_ref() else {
            return Ok(());
        };
        let supplied_source = config
            .get("asReplicationSource")
            .is_some_and(|v| !v.is_null());
        let supplied_destination = config
            .get("asReplicationDestination")
            .is_some_and(|v| !v.is_null());
        if supplied_source && supplied_destination {
            return Ok(());
        }
        let unreadable = || {
            Error::new(
                ErrorKind::ReplicationUnreadable,
                "cannot safely read existing bucket replication settings",
            )
        };
        let bucket = self
            .list(&crate::buckets::BucketFilter {
                bucket_id: Some(id.clone()),
                ..Default::default()
            })
            .await
            .map_err(|error| unreadable().with_source(Box::new(error)))?
            .into_iter()
            .find(|bucket| &bucket.bucket_id == id)
            .ok_or_else(unreadable)?;
        let current = match bucket.replication_configuration {
            Some(envelope) if !envelope.is_client_authorized_to_read => return Err(unreadable()),
            Some(envelope) => envelope.value,
            None => None,
        };
        if let Some(current) = current {
            let current = current.as_object().ok_or_else(unreadable)?;
            let config = update
                .replication_configuration
                .as_mut()
                .and_then(serde_json::Value::as_object_mut)
                .ok_or_else(unreadable)?;
            for (supplied, key) in [
                (supplied_source, "asReplicationSource"),
                (supplied_destination, "asReplicationDestination"),
            ] {
                if !supplied && let Some(value) = current.get(key).filter(|v| !v.is_null()) {
                    config.insert(key.to_owned(), value.clone());
                }
            }
        }
        if update.if_revision_is.is_none() {
            update.if_revision_is = Some(bucket.revision);
        }
        Ok(())
    }
}

/// Read authorization state of a bucket's replication configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReplicationRead {
    /// No settings have been configured.
    Absent,
    /// The calling key cannot read these settings.
    Hidden,
    /// The settings are visible to the calling key.
    Visible(ReplicationConfiguration),
}
impl crate::buckets::Bucket {
    /// Decode the response while distinguishing absent, hidden, and visible settings.
    pub fn typed_replication_configuration(&self) -> Result<ReplicationRead, crate::error::Error> {
        match &self.replication_configuration {
            None => Ok(ReplicationRead::Absent),
            Some(envelope) if !envelope.is_client_authorized_to_read => Ok(ReplicationRead::Hidden),
            Some(envelope) => match &envelope.value {
                None => Ok(ReplicationRead::Absent),
                Some(value) => serde_json::from_value(value.clone())
                    .map(ReplicationRead::Visible)
                    .map_err(|_| {
                        crate::error::Error::serialization(
                            "invalid replication configuration in bucket response",
                        )
                    }),
            },
        }
    }
}

#[cfg(test)]
#[path = "replication_tests.rs"]
mod tests;
