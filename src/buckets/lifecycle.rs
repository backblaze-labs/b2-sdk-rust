//! Typed bucket lifecycle rules and loss-aware read–modify–write helpers.
//!
//! Lifecycle rules can permanently delete data. An empty prefix matches the entire bucket; use it
//! only when that scope is intended. Rules replace the whole list, so use a bucket revision when
//! updating to avoid overwriting a concurrent change. See the
//! [B2 lifecycle reference](https://www.backblaze.com/docs/cloud-storage-lifecycle-rules).
//!
//! ```
//! use b2_sdk::buckets::{BucketCreate, BucketUpdate};
//! use b2_sdk::buckets::lifecycle::LifecycleRule;
//! let rule = LifecycleRule::new("logs/").with_days_from_hiding_to_deleting(Some(7));
//! let create = BucketCreate::default().with_lifecycle_rules(vec![rule]).unwrap();
//! let keep = BucketUpdate::default();
//! let clear = BucketUpdate::default().with_lifecycle_rules(Vec::<LifecycleRule>::new()).unwrap();
//! assert!(create.lifecycle_rules.is_some() && keep.lifecycle_rules.is_none() && clear.lifecycle_rules.unwrap().is_empty());
//! ```
use crate::buckets::{Bucket, BucketCreate, BucketUpdate};
use crate::error::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A lifecycle rule. An empty prefix applies to all files in the bucket and can delete data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct LifecycleRule {
    file_name_prefix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    days_from_uploading_to_hiding: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    days_from_hiding_to_deleting: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    days_from_starting_to_canceling_unfinished_large_files: Option<u32>,
}
impl LifecycleRule {
    /// Construct a rule for `prefix`; an empty prefix matches every file in the bucket.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            file_name_prefix: prefix.into(),
            days_from_uploading_to_hiding: None,
            days_from_hiding_to_deleting: None,
            days_from_starting_to_canceling_unfinished_large_files: None,
        }
    }
    /// Set days from upload to hiding; use `None` to omit the setting.
    ///
    /// ```
    /// # use b2_sdk::buckets::lifecycle::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: LifecycleRule, days: Option<u32>) {
    /// let options = options.with_days_from_uploading_to_hiding(days);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_days_from_uploading_to_hiding(mut self, days: Option<u32>) -> Self {
        self.days_from_uploading_to_hiding = days;
        self
    }
    /// Set days from hiding to deletion; use `None` to omit the setting.
    ///
    /// ```
    /// # use b2_sdk::buckets::lifecycle::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: LifecycleRule, days: Option<u32>) {
    /// let options = options.with_days_from_hiding_to_deleting(days);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_days_from_hiding_to_deleting(mut self, days: Option<u32>) -> Self {
        self.days_from_hiding_to_deleting = days;
        self
    }
    /// Set days from starting to canceling an unfinished large file.
    ///
    /// ```
    /// # use b2_sdk::buckets::lifecycle::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: LifecycleRule, days: Option<u32>) {
    /// let options = options.with_days_from_starting_to_canceling(days);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_days_from_starting_to_canceling(mut self, days: Option<u32>) -> Self {
        self.days_from_starting_to_canceling_unfinished_large_files = days;
        self
    }
    /// Change the prefix. An empty prefix matches every file in the bucket.
    ///
    /// ```
    /// # use b2_sdk::buckets::lifecycle::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: LifecycleRule, prefix: impl Into<String>) {
    /// let options = options.with_prefix(prefix);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.file_name_prefix = prefix.into();
        self
    }
    /// Return the file-name prefix; empty means the entire bucket.
    pub fn prefix(&self) -> &str {
        &self.file_name_prefix
    }
    /// Return the upload-to-hide interval.
    ///
    /// ```
    /// # use b2_sdk::buckets::lifecycle::LifecycleRule;
    /// # fn inspect(value: &LifecycleRule) {
    /// let field = value.days_from_uploading_to_hiding();
    /// # let _ = field;
    /// # }
    /// ```
    pub fn days_from_uploading_to_hiding(&self) -> Option<u32> {
        self.days_from_uploading_to_hiding
    }
    /// Return the hide-to-delete interval.
    ///
    /// ```
    /// # use b2_sdk::buckets::lifecycle::LifecycleRule;
    /// # fn inspect(value: &LifecycleRule) {
    /// let field = value.days_from_hiding_to_deleting();
    /// # let _ = field;
    /// # }
    /// ```
    pub fn days_from_hiding_to_deleting(&self) -> Option<u32> {
        self.days_from_hiding_to_deleting
    }
    /// Return the unfinished-large-file cancellation interval.
    ///
    /// ```
    /// # use b2_sdk::buckets::lifecycle::LifecycleRule;
    /// # fn inspect(value: &LifecycleRule) {
    /// let field = value.days_from_starting_to_canceling();
    /// # let _ = field;
    /// # }
    /// ```
    pub fn days_from_starting_to_canceling(&self) -> Option<u32> {
        self.days_from_starting_to_canceling_unfinished_large_files
    }
}
/// A typed list with its original server representation for loss-aware updates.
///
/// An unchanged parsed list keeps unknown members. Once the list or a known field changes, the
/// update is re-encoded from known fields; callers needing raw control may use the raw bucket field.
#[derive(Debug, Clone)]
pub struct LifecycleRules {
    rules: Vec<LifecycleRule>,
    original_known: Option<Vec<LifecycleRule>>,
    original_raw: Option<Vec<Value>>,
}
impl From<Vec<LifecycleRule>> for LifecycleRules {
    fn from(rules: Vec<LifecycleRule>) -> Self {
        Self {
            rules,
            original_known: None,
            original_raw: None,
        }
    }
}
impl LifecycleRules {
    /// Return the rules in service order.
    pub fn rules(&self) -> &[LifecycleRule] {
        &self.rules
    }
    /// Edit the rules. Changes cause an update to serialize only known fields.
    pub fn rules_mut(&mut self) -> &mut Vec<LifecycleRule> {
        &mut self.rules
    }
    fn encode(self) -> Result<Vec<Value>, Error> {
        if self.original_known.as_ref() == Some(&self.rules)
            && let Some(raw) = self.original_raw
        {
            return Ok(raw);
        }
        self.rules
            .into_iter()
            .map(|rule| {
                serde_json::to_value(rule)
                    .map_err(|_| Error::serialization("encoding lifecycle rule"))
            })
            .collect()
    }
}
impl BucketCreate {
    /// Set all lifecycle rules. An empty prefix can delete data throughout the bucket.
    pub fn with_lifecycle_rules(mut self, rules: impl Into<LifecycleRules>) -> Result<Self, Error> {
        self.lifecycle_rules = Some(rules.into().encode()?);
        Ok(self)
    }
}
impl BucketUpdate {
    /// Replace all lifecycle rules; an empty list clears them. An empty prefix matches all files.
    pub fn with_lifecycle_rules(mut self, rules: impl Into<LifecycleRules>) -> Result<Self, Error> {
        self.lifecycle_rules = Some(rules.into().encode()?);
        Ok(self)
    }
}
impl Bucket {
    /// Parse rules and retain the original list for a loss-aware unchanged update.
    pub fn typed_lifecycle_rules(&self) -> Result<LifecycleRules, Error> {
        let rules: Vec<LifecycleRule> = self
            .lifecycle_rules
            .iter()
            .cloned()
            .map(|value| {
                serde_json::from_value(value)
                    .map_err(|_| Error::serialization("invalid lifecycle rule in bucket response"))
            })
            .collect::<Result<_, _>>()?;
        Ok(LifecycleRules {
            original_known: Some(rules.clone()),
            original_raw: Some(self.lifecycle_rules.clone()),
            rules,
        })
    }
}
pub(super) fn validate_rules(rules: Option<&[Value]>) -> Result<(), Error> {
    for value in rules.unwrap_or_default() {
        let rule: LifecycleRule = serde_json::from_value(value.clone())
            .map_err(|_| Error::invalid_config("invalid lifecycle rule"))?;
        let counts = [
            rule.days_from_uploading_to_hiding,
            rule.days_from_hiding_to_deleting,
            rule.days_from_starting_to_canceling_unfinished_large_files,
        ];
        if counts.iter().all(Option::is_none) || counts.contains(&Some(0)) {
            return Err(Error::invalid_config(
                "lifecycle rule needs at least one positive day count",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
