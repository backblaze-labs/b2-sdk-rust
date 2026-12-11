use super::*;

#[test]
fn header_decoding_accepts_lowercase_escapes_and_rejects_invalid_bytes() {
    assert_eq!(decode_info("%c3%a9+%2f").unwrap(), "é /");
    for (encoded, expected) in [
        ("%G0", "malformed percent escape"),
        ("%c", "malformed percent escape"),
        ("%FF", "decoded value is not UTF-8"),
    ] {
        assert!(matches!(
            decode_info(encoded),
            Err(error) if error.kind() == crate::ErrorKind::InvalidConfig && error.to_string().contains(expected)
        ));
    }
}

#[test]
fn decoded_file_name_cannot_be_empty_but_file_info_can() {
    assert_eq!(decode_info("").unwrap(), "");
    assert!(matches!(
        decode_file_name(""),
        Err(error) if error.kind() == crate::ErrorKind::InvalidConfig && error.to_string().contains("file name must not be empty")
    ));
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn raw_download_encoding_preserves_dot_segments_and_rejects_empty_names() {
    assert_eq!(
        encode_download_name("../dir/./path with spaces").unwrap(),
        "../dir/./path%20with%20spaces"
    );
    let error = encode_download_name("").unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
}
