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
        serde_json::from_str(include_str!("../../tests/fixtures/v4/create_bucket.json")).unwrap();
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
