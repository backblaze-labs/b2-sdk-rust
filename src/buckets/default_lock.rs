//! Bucket default Object Lock settings.
//!
//! Object Lock cannot be disabled after it is enabled. Compliance retention cannot be shortened
//! or removed; a mistaken default can make subsequently uploaded versions undeletable for its
//! full duration. Setting retention needs `writeBucketRetentions`; reading it needs
//! `readBucketRetentions`. B2 enforces its upper duration limits. Clearing the default uses
//! `{"mode":null}`; its live behavior needs confirmation before release (issue #49).
//!
//! ```
//! use b2_sdk::buckets::{BucketCreate, BucketUpdate};
//! use b2_sdk::buckets::default_lock::{DefaultRetention, RetentionPeriod, RetentionUpdate};
//! use b2_sdk::types::RetentionMode;
//! // Create with Object Lock enabled; submit the retention in a later update.
//! let create = BucketCreate { file_lock_enabled: Some(true), ..Default::default() };
//! let retention = DefaultRetention::new(RetentionMode::Governance, RetentionPeriod::Days(7))?;
//! let mut set = BucketUpdate::default();
//! set.default_retention = RetentionUpdate::Set(retention);
//! let keep = BucketUpdate::default();
//! let mut clear = BucketUpdate::default();
//! clear.default_retention = RetentionUpdate::Clear;
//! assert!(DefaultRetention::new(RetentionMode::Compliance, RetentionPeriod::Years(0)).is_err());
//! # let _ = (create, set, keep, clear);
//! # Ok::<(), b2_sdk::Error>(())
//! ```
use crate::error::Error;
use crate::types::RetentionMode;
use serde::{Deserialize, Serialize};

/// A nonzero retention period in days or years. The service enforces upper bounds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "unit", content = "duration", rename_all = "lowercase")]
#[non_exhaustive]
pub enum RetentionPeriod {
    /// Retain for this many days.
    Days(u32),
    /// Retain for this many years.
    Years(u32),
}
/// A default retention mode and period for newly uploaded files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DefaultRetention {
    mode: RetentionMode,
    period: RetentionPeriod,
}
impl DefaultRetention {
    /// Construct retention; zero duration and unknown write modes are rejected.
    pub fn new(mode: RetentionMode, period: RetentionPeriod) -> Result<Self, Error> {
        let value = Self { mode, period };
        value.validate()?;
        Ok(value)
    }
    /// Return the retention mode.
    pub fn mode(&self) -> &RetentionMode {
        &self.mode
    }
    /// Return the retention period.
    pub fn period(&self) -> &RetentionPeriod {
        &self.period
    }
    fn validate(&self) -> Result<(), Error> {
        if matches!(
            self.period,
            RetentionPeriod::Days(0) | RetentionPeriod::Years(0)
        ) || matches!(self.mode, RetentionMode::Unknown(_))
        {
            return Err(Error::invalid_config("invalid default retention"));
        }
        Ok(())
    }
}

/// How a bucket update treats the default retention.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum RetentionUpdate {
    /// Leave the stored default unchanged.
    #[default]
    Keep,
    /// Replace the default retention.
    Set(DefaultRetention),
    /// Clear the default. Its wire form requires live confirmation before release (issue #49).
    Clear,
}
impl RetentionUpdate {
    pub(super) fn is_keep(&self) -> bool {
        matches!(self, Self::Keep)
    }
}
impl Serialize for RetentionUpdate {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Keep => serializer.serialize_none(),
            Self::Set(value) => value.serialize(serializer),
            Self::Clear => serde_json::json!({"mode":null}).serialize(serializer),
        }
    }
}
pub(super) fn validate_update(value: &RetentionUpdate) -> Result<(), Error> {
    if let RetentionUpdate::Set(retention) = value {
        retention.validate()?;
    }
    Ok(())
}

/// Read authorization state of bucket Object Lock settings.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileLockRead {
    /// The response has no readable configuration value.
    Absent,
    /// The calling key cannot read the settings.
    Hidden,
    /// A readable configuration.
    Visible(FileLockConfiguration),
}
/// Parsed Object Lock settings returned by B2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileLockConfiguration {
    /// Whether Object Lock is enabled.
    pub is_file_lock_enabled: bool,
    /// The default retention, if both mode and unit are present.
    pub default_retention: Option<DefaultRetention>,
}
impl crate::buckets::Bucket {
    /// Decode Object Lock settings, distinguishing hidden, absent, and visible values.
    pub fn typed_file_lock_configuration(&self) -> Result<FileLockRead, Error> {
        let Some(envelope) = &self.file_lock_configuration else {
            return Ok(FileLockRead::Absent);
        };
        if !envelope.is_client_authorized_to_read {
            return Ok(FileLockRead::Hidden);
        }
        let Some(value) = &envelope.value else {
            return Ok(FileLockRead::Absent);
        };
        let enabled = value
            .get("isFileLockEnabled")
            .and_then(serde_json::Value::as_bool)
            .ok_or_else(|| Error::serialization("invalid Object Lock response"))?;
        let default = value.get("defaultRetention");
        let has_mode = default
            .and_then(|v| v.get("mode"))
            .is_some_and(|v| !v.is_null());
        let has_unit = default
            .and_then(|v| v.get("period"))
            .and_then(|v| v.get("unit"))
            .is_some_and(|v| !v.is_null());
        let default_retention = if has_mode && has_unit {
            Some(
                serde_json::from_value(default.cloned().expect("present default"))
                    .map_err(|_| Error::serialization("invalid default retention response"))?,
            )
        } else {
            None
        };
        Ok(FileLockRead::Visible(FileLockConfiguration {
            is_file_lock_enabled: enabled,
            default_retention,
        }))
    }
}

impl crate::buckets::BucketsClient {
    pub(super) async fn prepare_file_lock(
        &self,
        id: &crate::types::BucketId,
        update: &mut crate::buckets::BucketUpdate,
    ) -> Result<(), Error> {
        if update.file_lock_enabled != Some(true) {
            return Ok(());
        }
        let unreadable = || {
            Error::new(
                crate::error::ErrorKind::ObjectLockUnreadable,
                "cannot safely read bucket Object Lock settings",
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
        match bucket
            .typed_file_lock_configuration()
            .map_err(|_| unreadable())?
        {
            FileLockRead::Visible(config) if config.is_file_lock_enabled => {
                update.file_lock_enabled = None
            }
            FileLockRead::Visible(_) => {}
            FileLockRead::Absent | FileLockRead::Hidden => return Err(unreadable()),
        }
        if update.if_revision_is.is_none() {
            update.if_revision_is = Some(bucket.revision);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "default_lock_tests.rs"]
mod tests;
