//! Typed CORS rules for bucket create and update.
//!
//! Rules replace the complete list; fetch the bucket before editing and use its revision to avoid
//! losing a concurrent change. An origin of `*` permits every origin and is a caller decision.
//! B2 requires a maximum age on writes and owns the upper limits for rules and fields. See the
//! [B2 CORS rule reference](https://www.backblaze.com/docs/cloud-storage-cross-origin-resource-sharing-rules).
//!
//! ```
//! use b2_sdk::buckets::{BucketCreate, BucketUpdate};
//! use b2_sdk::buckets::cors::{CorsOperation, CorsRule};
//! let rule = CorsRule::new("web", vec!["https://example.com".into()],
//!     vec![CorsOperation::DownloadByName, CorsOperation::Other("future_operation".into())], 60);
//! let create = BucketCreate::default().with_cors_rules(vec![rule]).unwrap();
//! let keep = BucketUpdate::default(); // None leaves existing rules untouched.
//! let clear = BucketUpdate::default().with_cors_rules(vec![]).unwrap(); // Some(empty) clears.
//! assert!(create.cors_rules.is_some() && keep.cors_rules.is_none() && clear.cors_rules.unwrap().is_empty());
//! // Invalid or duplicate rules are rejected as InvalidConfig when create/update is called.
//! ```
use crate::buckets::{Bucket, BucketCreate, BucketUpdate};
use crate::error::Error;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// A CORS operation. Unknown service values round-trip through `Other`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CorsOperation {
    /// B2 download by name.
    DownloadByName,
    /// B2 download by ID.
    DownloadById,
    /// B2 single-file upload.
    UploadFile,
    /// B2 large-file part upload.
    UploadPart,
    /// S3-compatible delete object.
    S3DeleteObject,
    /// S3-compatible get object.
    S3GetObject,
    /// S3-compatible head object.
    S3HeadObject,
    /// S3-compatible put object.
    S3PutObject,
    /// A service operation unknown to this SDK.
    Other(String),
}
impl CorsOperation {
    fn as_str(&self) -> &str {
        match self {
            Self::DownloadByName => "b2_download_file_by_name",
            Self::DownloadById => "b2_download_file_by_id",
            Self::UploadFile => "b2_upload_file",
            Self::UploadPart => "b2_upload_part",
            Self::S3DeleteObject => "s3_delete",
            Self::S3GetObject => "s3_get",
            Self::S3HeadObject => "s3_head",
            Self::S3PutObject => "s3_put",
            Self::Other(value) => value,
        }
    }
}
impl Serialize for CorsOperation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for CorsOperation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "b2_download_file_by_name" => Self::DownloadByName,
            "b2_download_file_by_id" => Self::DownloadById,
            "b2_upload_file" => Self::UploadFile,
            "b2_upload_part" => Self::UploadPart,
            "s3_delete" => Self::S3DeleteObject,
            "s3_get" => Self::S3GetObject,
            "s3_head" => Self::S3HeadObject,
            "s3_put" => Self::S3PutObject,
            _ => Self::Other(value),
        })
    }
}
/// A CORS rule. Unknown members from B2 are retained when the rule is reserialized.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct CorsRule {
    #[serde(rename = "corsRuleName")]
    name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    allowed_origins: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    allowed_operations: Vec<CorsOperation>,
    #[serde(
        default,
        deserialize_with = "null_headers_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    allowed_headers: Vec<String>,
    #[serde(
        default,
        deserialize_with = "null_headers_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    expose_headers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_age_seconds: Option<u32>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}
fn null_headers_as_empty<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
}

impl CorsRule {
    /// Construct a rule with the required name, origins, operations and maximum age in seconds.
    pub fn new(
        name: impl Into<String>,
        origins: Vec<String>,
        operations: Vec<CorsOperation>,
        max_age_seconds: u32,
    ) -> Self {
        Self {
            name: name.into(),
            allowed_origins: origins,
            allowed_operations: operations,
            allowed_headers: Vec::new(),
            expose_headers: Vec::new(),
            max_age_seconds: Some(max_age_seconds),
            extra: BTreeMap::new(),
        }
    }
    /// Set headers allowed in a preflight request.
    pub fn allowed_headers(mut self, headers: Vec<String>) -> Self {
        self.allowed_headers = headers;
        self
    }
    /// Set response headers exposed to the browser.
    pub fn expose_headers(mut self, headers: Vec<String>) -> Self {
        self.expose_headers = headers;
        self
    }
    /// Return the rule name.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Return the allowed origins.
    pub fn origins(&self) -> &[String] {
        &self.allowed_origins
    }
    /// Return the allowed operations, including any unknown values.
    pub fn operations(&self) -> &[CorsOperation] {
        &self.allowed_operations
    }
    /// Return headers allowed in a preflight request.
    pub fn allowed_header_names(&self) -> &[String] {
        &self.allowed_headers
    }
    /// Return response headers exposed to the browser.
    pub fn exposed_header_names(&self) -> &[String] {
        &self.expose_headers
    }
    /// Return the maximum age, if present in a parsed response.
    pub fn max_age_seconds(&self) -> Option<u32> {
        self.max_age_seconds
    }
}
fn encode_rules(rules: Vec<CorsRule>) -> Result<Vec<Value>, Error> {
    rules
        .into_iter()
        .map(|rule| {
            serde_json::to_value(rule).map_err(|_| Error::serialization("encoding CORS rule"))
        })
        .collect()
}
impl BucketCreate {
    /// Replace the raw CORS field with typed rules; rules are validated before any create request.
    pub fn with_cors_rules(mut self, rules: Vec<CorsRule>) -> Result<Self, Error> {
        self.cors_rules = Some(encode_rules(rules)?);
        Ok(self)
    }
}
impl BucketUpdate {
    /// Replace all CORS rules; an empty list clears them. Invalid rules fail before any request.
    pub fn with_cors_rules(mut self, rules: Vec<CorsRule>) -> Result<Self, Error> {
        self.cors_rules = Some(encode_rules(rules)?);
        Ok(self)
    }
}
impl Bucket {
    /// Parse the raw response rules while retaining unknown operation names and members.
    pub fn typed_cors_rules(&self) -> Result<Vec<CorsRule>, Error> {
        self.cors_rules
            .iter()
            .cloned()
            .map(|value| {
                serde_path_to_error::deserialize(value).map_err(|error| {
                    Error::serialization(format!("invalid CORS rule in bucket response: {error}"))
                })
            })
            .collect()
    }
}
pub(super) fn validate_rules(rules: Option<&[Value]>) -> Result<(), Error> {
    let mut names = HashSet::new();
    for value in rules.unwrap_or_default() {
        let rule: CorsRule = serde_path_to_error::deserialize(value.clone())
            .map_err(|error| Error::invalid_config(format!("invalid CORS rule: {error}")))?;
        if rule.name.is_empty()
            || rule.allowed_origins.is_empty()
            || rule.allowed_operations.is_empty()
            || rule.max_age_seconds.is_none()
            || !names.insert(rule.name)
        {
            return Err(Error::invalid_config(
                "CORS rules need unique names, origins, operations and max age",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod response_regressions {
    use super::*;
    use serde_json::json;

    #[test]
    fn cors_operation_names_round_trip_including_future_service_values() {
        for (wire, operation) in [
            ("b2_download_file_by_name", CorsOperation::DownloadByName),
            ("b2_download_file_by_id", CorsOperation::DownloadById),
            ("b2_upload_file", CorsOperation::UploadFile),
            ("b2_upload_part", CorsOperation::UploadPart),
            ("s3_delete", CorsOperation::S3DeleteObject),
            ("s3_get", CorsOperation::S3GetObject),
            ("s3_head", CorsOperation::S3HeadObject),
            ("s3_put", CorsOperation::S3PutObject),
            ("future", CorsOperation::Other("future".into())),
        ] {
            assert_eq!(
                serde_json::from_value::<CorsOperation>(json!(wire)).unwrap(),
                operation
            );
            assert_eq!(serde_json::to_value(operation).unwrap(), wire);
        }
    }

    #[test]
    fn cors_rules_use_the_same_wire_shape_on_create_and_update() {
        let rule = CorsRule::new(
            "web",
            vec!["https://example.invalid".into()],
            vec![CorsOperation::DownloadByName],
            60,
        )
        .allowed_headers(vec!["X-Bz-File-Name".into()])
        .expose_headers(vec!["X-Bz-File-Id".into()]);
        assert_eq!(rule.name(), "web");
        assert_eq!(rule.origins(), ["https://example.invalid"]);
        assert_eq!(rule.operations(), [CorsOperation::DownloadByName]);
        assert_eq!(rule.allowed_header_names(), ["X-Bz-File-Name"]);
        assert_eq!(rule.exposed_header_names(), ["X-Bz-File-Id"]);
        assert_eq!(rule.max_age_seconds(), Some(60));
        let create = BucketCreate::default()
            .with_cors_rules(vec![rule.clone()])
            .unwrap()
            .cors_rules
            .unwrap();
        let update = BucketUpdate::default()
            .with_cors_rules(vec![rule])
            .unwrap()
            .cors_rules
            .unwrap();
        assert_eq!(
            create,
            [json!({
                "corsRuleName":"web", "allowedOrigins":["https://example.invalid"],
                "allowedOperations":["b2_download_file_by_name"], "allowedHeaders":["X-Bz-File-Name"],
                "exposeHeaders":["X-Bz-File-Id"], "maxAgeSeconds":60,
            })]
        );
        assert_eq!(update, create);
        assert!(validate_rules(Some(&update)).is_ok());
        let mut duplicate = update.clone();
        duplicate.extend(update);
        assert_eq!(
            validate_rules(Some(&duplicate)).unwrap_err().kind(),
            crate::ErrorKind::InvalidConfig
        );
    }

    fn rule() -> Value {
        json!({"corsRuleName":"example", "allowedOrigins":["https://example.com"],
            "allowedOperations":["b2_download_file_by_name"], "maxAgeSeconds":0})
    }

    #[test]
    fn malformed_headers_report_field_path_for_response_and_validation() {
        let mut value = rule();
        value["allowedHeaders"] = json!(7);
        let mut bucket: Bucket =
            serde_json::from_str(include_str!("../../tests/fixtures/v4/create_bucket.json"))
                .unwrap();
        bucket.cors_rules = vec![value.clone()];
        let response_error = bucket.typed_cors_rules().unwrap_err().to_string();
        let validation_error = validate_rules(Some(&[value])).unwrap_err().to_string();
        for error in [response_error, validation_error] {
            assert!(
                error.contains("allowedHeaders"),
                "missing field path: {error}"
            );
            assert!(
                error.contains("invalid type"),
                "missing serde reason: {error}"
            );
        }
    }

    #[test]
    fn response_null_allowed_headers() {
        let mut value = rule();
        value["allowedHeaders"] = Value::Null;
        let parsed: CorsRule = serde_json::from_value(value).unwrap();
        assert!(parsed.allowed_header_names().is_empty());
    }

    #[test]
    fn response_null_expose_headers() {
        let mut value = rule();
        value["exposeHeaders"] = Value::Null;
        let parsed: CorsRule = serde_json::from_value(value).unwrap();
        assert!(parsed.exposed_header_names().is_empty());
    }

    #[test]
    fn response_two_rules_keep_zero_age_and_unknown_values() {
        let mut other = rule();
        other["corsRuleName"] = json!("other-rule");
        other["allowedOperations"] = json!(["future_operation"]);
        other["futureField"] = json!({"value": 7});
        let rules: Vec<CorsRule> = serde_json::from_value(json!([rule(), other.clone()])).unwrap();
        assert_eq!(rules[0].max_age_seconds(), Some(0));
        assert!(rules[0].allowed_header_names().is_empty());
        assert!(rules[0].exposed_header_names().is_empty());
        assert_eq!(serde_json::to_value(&rules[1]).unwrap(), other);
    }
}
