use super::*;

#[test]
fn wire_ids_reject_empty_strings_and_display_verbatim() {
    let error = serde_json::from_str::<FileId>(r#""""#).unwrap_err();
    assert!(error.to_string().contains("FileId must not be empty"));
    assert!(matches!(
        BucketName::new(""),
        Err(ref error) if error.kind() == crate::ErrorKind::InvalidConfig
    ));
    let id = FileId::new("4_z-test-id").unwrap();
    assert_eq!(id.to_string(), "4_z-test-id");
}

#[test]
fn sha1_wire_values_round_trip_without_promoting_unverified_digests() {
    let digest = "0123456789abcdef0123456789abcdef01234567";
    let unverified = format!("unverified:{digest}");
    for (wire, value) in [
        (
            digest,
            ContentSha1::Digest(Sha1Digest::from_hex(digest).unwrap()),
        ),
        (
            unverified.as_str(),
            ContentSha1::Unverified(Sha1Digest::from_hex(digest).unwrap()),
        ),
        ("none", ContentSha1::None),
        ("hex_digits_at_end", ContentSha1::HexDigitsAtEnd),
    ] {
        let raw = serde_json::to_string(wire).unwrap();
        assert_eq!(serde_json::from_str::<ContentSha1>(&raw).unwrap(), value);
        assert_eq!(serde_json::to_string(&value).unwrap(), raw);
    }
}

#[test]
fn sha1_deserialization_reports_wrong_length_and_invalid_digits() {
    for (wire, expected) in [
        ("unverified:123", "must be 40 hex characters"),
        (
            "0123456789abcdef0123456789abcdef0123456A",
            "must be lowercase hex",
        ),
    ] {
        let raw = serde_json::to_string(wire).unwrap();
        let error = serde_json::from_str::<ContentSha1>(&raw).unwrap_err();
        assert!(error.to_string().contains(expected));
    }
}
