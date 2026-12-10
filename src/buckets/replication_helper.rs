//! Replication setup across two buckets. This does not provision keys or verify their permissions.
//! Writes are non-atomic: the destination is updated first. On partial failure, inspect the source
//! error before retrying with the same key IDs and options; never assume the first write was rolled back.
//!
//! Source replication keys need `readFiles`, `readFileLegalHolds`, and `readFileRetentions`;
//! destination keys need `writeFiles`, `writeFileLegalHolds`, `writeFileRetentions`, and
//! `deleteFiles`. Clients reading configuration need `listBuckets` and `readBucketReplications`;
//! clients writing need `writeBuckets` and `writeBucketReplications`. Provision and check those
//! permissions separately. The simulator stores configuration but does not replicate files.
#![allow(clippy::field_reassign_with_default)]

use crate::buckets::replication::{
    ReplicationConfiguration, ReplicationDestination, ReplicationRead, ReplicationRule,
    ReplicationSource,
};
use crate::buckets::{Bucket, BucketFilter, BucketUpdate, BucketsClient};
use crate::error::{Error, ErrorKind};
use crate::types::BucketId;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;

/// Options for a replication rule. By default it matches all files and replicates new files only.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ReplicationOptions {
    /// Optional explicit rule name.
    pub name: Option<String>,
    /// Optional priority, from 1 through 2,147,483,647, matching the [blazer helper](https://github.com/Backblaze/blazer/blob/cc4052204b1728ced3f93c9e512083383f984058/b2/replication.go).
    pub priority: Option<u32>,
    /// File prefix; an empty string matches all files.
    pub file_name_prefix: String,
    /// Whether to include pre-existing files.
    pub include_existing_files: bool,
}
/// Configurations after a successful setup.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ReplicationSetup {
    /// Source bucket configuration.
    pub source: ReplicationConfiguration,
    /// Destination bucket configuration.
    pub destination: ReplicationConfiguration,
}
async fn read(client: &BucketsClient, id: &BucketId) -> Result<Bucket, Error> {
    client
        .list(&BucketFilter {
            bucket_id: Some(id.clone()),
            ..Default::default()
        })
        .await
        .map_err(|_| {
            Error::new(
                ErrorKind::ReplicationUnreadable,
                "cannot read bucket replication settings",
            )
        })?
        .into_iter()
        .find(|bucket| &bucket.bucket_id == id)
        .ok_or_else(|| {
            Error::new(
                ErrorKind::ReplicationUnreadable,
                "cannot read bucket replication settings",
            )
        })
}
fn config(bucket: &Bucket) -> Result<ReplicationConfiguration, Error> {
    match bucket.typed_replication_configuration()? {
        ReplicationRead::Absent => Ok(ReplicationConfiguration::default()),
        ReplicationRead::Hidden => Err(Error::new(
            ErrorKind::ReplicationUnreadable,
            "cannot read bucket replication settings",
        )),
        ReplicationRead::Visible(value) => Ok(value),
    }
}
/// Configure replication between two buckets; source and destination may use different accounts.
/// Both buckets are read first. Writes are revision-guarded and destination-first. If the source
/// write fails after destination succeeds, `ReplicationPartial` tells the caller to retry with the
/// same inputs. Keys and permissions are supplied and managed by the caller.
pub async fn setup_replication(
    source_client: &BucketsClient,
    source_id: &BucketId,
    destination_client: &BucketsClient,
    destination_id: &BucketId,
    source_key_id: &str,
    destination_key_id: &str,
    options: ReplicationOptions,
) -> Result<ReplicationSetup, Error> {
    if source_id == destination_id
        || source_key_id.is_empty()
        || destination_key_id.is_empty()
        || options
            .priority
            .is_some_and(|p| !(1..=2_147_483_647).contains(&p))
    {
        return Err(Error::invalid_config("invalid replication setup options"));
    }
    let source_bucket = read(source_client, source_id).await?;
    let destination_bucket = read(destination_client, destination_id).await?;
    let source_config = config(&source_bucket)?;
    let destination_config = config(&destination_bucket)?;
    let mut source_side = source_bucket
        .replication_configuration
        .as_ref()
        .and_then(|e| e.value.as_ref())
        .and_then(|v| v.get("asReplicationSource"))
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| serde_json::json!({"sourceApplicationKeyId":"", "replicationRules":[]}));
    if !source_side.is_object() {
        return Err(Error::serialization("invalid replication source"));
    }
    let mut destination_side = destination_bucket
        .replication_configuration
        .as_ref()
        .and_then(|e| e.value.as_ref())
        .and_then(|v| v.get("asReplicationDestination"))
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| serde_json::json!({"sourceToDestinationKeyMapping":{}}));
    if !destination_side.is_object() {
        return Err(Error::serialization("invalid replication destination"));
    }
    let existing_source = source_config
        .as_replication_source
        .unwrap_or_else(|| ReplicationSource::new("", Vec::new()));
    if !existing_source.source_application_key_id.is_empty()
        && existing_source.source_application_key_id != source_key_id
    {
        return Err(Error::invalid_config("source replication key conflicts"));
    }
    let existing_destination = destination_config
        .as_replication_destination
        .unwrap_or_else(|| ReplicationDestination::new(BTreeMap::new()));
    if existing_destination
        .source_to_destination_key_mapping
        .get(source_key_id)
        .is_some_and(|id| id != destination_key_id)
    {
        return Err(Error::invalid_config(
            "destination replication mapping conflicts",
        ));
    }
    let destination_changed = !existing_destination
        .source_to_destination_key_mapping
        .contains_key(source_key_id);
    let digest = Sha1::digest(options.file_name_prefix.as_bytes());
    let suffix: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    let name = options
        .name
        .clone()
        .unwrap_or_else(|| format!("replicate-{}-{suffix}", destination_id.as_str()));
    if name.is_empty() {
        return Err(Error::invalid_config("replication rule name is empty"));
    }
    let found = existing_source
        .replication_rules
        .iter()
        .find(|rule| rule.replication_rule_name == name);
    if let Some(rule) = found
        && (rule.destination_bucket_id != destination_id.as_str()
            || rule.file_name_prefix != options.file_name_prefix
            || rule.include_existing_files != options.include_existing_files
            || !rule.is_enabled
            || options.priority.is_some_and(|p| p != rule.priority))
    {
        return Err(Error::invalid_config("existing replication rule conflicts"));
    }
    if found.is_none() && existing_source.replication_rules.len() >= 2 {
        return Err(Error::invalid_config(
            "replication source already has two rules",
        ));
    }
    let source_changed = found.is_none() || existing_source.source_application_key_id.is_empty();
    if source_changed {
        source_side["sourceApplicationKeyId"] = serde_json::json!(source_key_id);
        if found.is_none() {
            let priority = options.priority.unwrap_or_else(|| {
                existing_source
                    .replication_rules
                    .iter()
                    .map(|r| r.priority)
                    .max()
                    .map_or(128, |max| max.saturating_add(5).min(2_147_483_647))
            });
            let mut rule = ReplicationRule::new(name, destination_id.as_str());
            rule.priority = priority;
            rule.file_name_prefix = options.file_name_prefix;
            rule.include_existing_files = options.include_existing_files;
            source_side["replicationRules"]
                .as_array_mut()
                .ok_or_else(|| Error::serialization("invalid replication source rules"))?
                .push(
                    serde_json::to_value(rule)
                        .map_err(|_| Error::serialization("encoding replication rule"))?,
                );
        }
    }
    if destination_changed {
        destination_side["sourceToDestinationKeyMapping"]
            .as_object_mut()
            .ok_or_else(|| Error::serialization("invalid replication destination mapping"))?
            .insert(
                source_key_id.to_owned(),
                serde_json::json!(destination_key_id),
            );
    }
    if destination_changed {
        let mut update = {
            let mut update = BucketUpdate::default();
            update.replication_configuration =
                Some(serde_json::json!({"asReplicationDestination":destination_side}));
            update
        };
        update.if_revision_is = Some(destination_bucket.revision);
        destination_client.update(destination_id, update).await?;
    }
    if source_changed {
        let mut update = {
            let mut update = BucketUpdate::default();
            update.replication_configuration =
                Some(serde_json::json!({"asReplicationSource":source_side}));
            update
        };
        update.if_revision_is = Some(source_bucket.revision);
        if let Err(error) = source_client.update(source_id, update).await {
            if destination_changed {
                return Err(Error::new(
                    ErrorKind::ReplicationPartial,
                    "destination mapping was updated; inspect the source error before retry with the same key IDs and options",
                ).with_source(Box::new(error)));
            }
            return Err(error);
        }
    }
    let mut source = config(&source_bucket)?;
    source.as_replication_source = Some(
        serde_json::from_value(source_side)
            .map_err(|_| Error::serialization("invalid resulting replication source"))?,
    );
    let mut destination = config(&destination_bucket)?;
    destination.as_replication_destination = Some(
        serde_json::from_value(destination_side)
            .map_err(|_| Error::serialization("invalid resulting replication destination"))?,
    );
    Ok(ReplicationSetup {
        source,
        destination,
    })
}

/// Read all source replication rules, including disabled rules. A hidden or unreadable
/// configuration returns `ReplicationUnreadable`; an absent configuration returns an empty list.
pub async fn replication_status(
    client: &BucketsClient,
    bucket_id: &BucketId,
) -> Result<Vec<ReplicationRule>, Error> {
    let bucket = read(client, bucket_id).await?;
    Ok(config(&bucket)?
        .as_replication_source
        .map_or_else(Vec::new, |source| source.replication_rules))
}
