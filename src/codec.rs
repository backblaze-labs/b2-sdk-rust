//! Percent-encoding for `X-Bz-File-Name` and `X-Bz-Info-*`.
//!
//! Unreserved bytes (`A-Za-z0-9-_.~`) stay literal; `/` stays literal in file names only; every
//! other byte becomes `%XX` (uppercase hex), so a space is always `%20`, never `+`. Decoding accepts
//! either hex case and maps a literal `+` to a space, matching blazer's `url.QueryUnescape`.

use crate::Error;

/// Maximum decoded file-name length in bytes.
pub const MAX_FILE_NAME_BYTES: usize = 1024;

fn encode(s: &str, keep_slash: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (keep_slash && b == b'/')
        {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xf) as usize] as char);
        }
    }
    out
}

fn decode(s: &str) -> Result<String, Error> {
    let b = s.as_bytes();
    let hex = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let v = b
                    .get(i + 1..i + 3)
                    .and_then(|p| Some((hex(p[0])? << 4) | hex(p[1])?))
                    .ok_or_else(|| Error::invalid_config("malformed percent escape"))?;
                out.push(v);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| Error::invalid_config("decoded value is not UTF-8"))
}

fn check_name(name: &str) -> Result<(), Error> {
    if name.is_empty() {
        return Err(Error::invalid_config("file name must not be empty"));
    }
    if name.len() > MAX_FILE_NAME_BYTES {
        return Err(Error::invalid_config(format!(
            "file name is {} bytes, limit is {MAX_FILE_NAME_BYTES}",
            name.len()
        )));
    }
    Ok(())
}

/// Encode the raw name for a download request without normalizing path segments.
#[cfg(feature = "unstable-data-plane")]
pub(crate) fn encode_download_name(name: &str) -> Result<String, crate::Error> {
    encode_name(name).map_err(|_| crate::Error::invalid_config("invalid file name"))
}

/// Encode a file name for both the upload header and raw download paths.
#[cfg(any(test, feature = "unstable-data-plane", feature = "simulator"))]
fn encode_name(name: &str) -> Result<String, Error> {
    check_name(name)?;
    Ok(encode(name, true))
}

/// Encodes a file name for `X-Bz-File-Name` or a download URL path. Rejects an empty name or one
/// over 1,024 UTF-8 bytes.
#[cfg(any(test, feature = "unstable-data-plane", feature = "simulator"))]
pub(crate) fn encode_file_name(name: &str) -> Result<String, Error> {
    encode_name(name)
}

/// Decodes an `X-Bz-File-Name` value, enforcing the same limits on the decoded name.
pub fn decode_file_name(encoded: &str) -> Result<String, Error> {
    let name = decode(encoded)?;
    check_name(&name)?;
    Ok(name)
}

/// Encodes an `X-Bz-Info-*` name or value; `/` is encoded as `%2F`.
pub fn encode_info(s: &str) -> String {
    encode(s, false)
}

/// Decodes an `X-Bz-Info-*` name or value.
pub fn decode_info(encoded: &str) -> Result<String, Error> {
    decode(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_decoding_accepts_lowercase_escapes_and_rejects_invalid_bytes() {
        assert_eq!(decode_info("%c3%a9+%2f").unwrap(), "é /");
        for (encoded, expected) in [
            ("%G0", "malformed percent escape"),
            ("%c", "malformed percent escape"),
            ("%FF", "decoded value is not UTF-8"),
        ] {
            let error = decode_info(encoded).unwrap_err();
            assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
            assert_eq!(error.message(), expected);
        }
    }

    #[test]
    fn decoded_file_name_cannot_be_empty_but_file_info_can() {
        assert_eq!(decode_info("").unwrap(), "");
        let error = decode_file_name("").unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
        assert_eq!(error.message(), "file name must not be empty");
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

    proptest::proptest! {
        #[test]
        fn upload_name_codec_round_trips_utf8(name in "(?s).{1,200}") {
            let encoded = crate::codec::encode_file_name(&name).unwrap();
            let decoded = crate::codec::decode_file_name(&encoded).unwrap();
            proptest::prop_assert_eq!(decoded, name);
        }
    }

    use proptest::prelude::*;

    #[test]
    fn r5_named_vectors() {
        assert_eq!(encode_file_name("a b/ü.txt").unwrap(), "a%20b/%C3%BC.txt");
        assert_eq!(
            encode_file_name("dir/a%b+c#d?e.txt").unwrap(),
            "dir/a%25b%2Bc%23d%3Fe.txt"
        );
        assert_eq!(
            decode_file_name("dir/a%25b%2Bc%23d%3Fe.txt").unwrap(),
            "dir/a%b+c#d?e.txt"
        );
    }

    #[test]
    fn r5_info_encodes_slash_and_unreserved_stay() {
        assert_eq!(encode_info("a/b c~-_."), "a%2Fb%20c~-_.");
        assert_eq!(decode_info("a%2fb%2Fc").unwrap(), "a/b/c");
    }

    #[test]
    fn r5_decode_maps_plus_to_space_and_accepts_either_case() {
        assert_eq!(decode_file_name("a+b%c3%bc").unwrap(), "a bü");
    }

    #[test]
    fn decoder_finishes_each_kind_of_input_byte() {
        // Each branch must consume input, including at offset zero.
        for (wire, decoded) in [("+", " "), ("a", "a"), ("%61", "a")] {
            assert_eq!(decode_info(wire).unwrap(), decoded);
        }
    }

    #[test]
    fn r6_length_boundary() {
        assert!(encode_file_name(&"a".repeat(1024)).is_ok());
        assert_eq!(
            encode_file_name(&"a".repeat(1025)).unwrap_err().kind(),
            crate::ErrorKind::InvalidConfig
        );
        // Decoded length counts, not encoded length: 1,024 'a' as %61 is fine, 1,025 is not.
        assert!(decode_file_name(&"%61".repeat(1024)).is_ok());
        assert_eq!(
            decode_file_name(&"%61".repeat(1025)).unwrap_err().kind(),
            crate::ErrorKind::InvalidConfig
        );
        // Multibyte: 512 two-byte chars is exactly 1,024 bytes.
        assert!(encode_file_name(&"ü".repeat(512)).is_ok());
        assert!(encode_file_name(&"ü".repeat(513)).is_err());
    }

    #[test]
    fn r6_empty_and_malformed() {
        assert_eq!(
            encode_file_name("").unwrap_err().kind(),
            crate::ErrorKind::InvalidConfig
        );
        assert_eq!(
            decode_file_name("").unwrap_err().kind(),
            crate::ErrorKind::InvalidConfig
        );
        for bad in ["%zz", "%", "%4", "a%4", "%G1", "%FF"] {
            assert_eq!(
                decode_file_name(bad).unwrap_err().kind(),
                crate::ErrorKind::InvalidConfig,
                "{bad}"
            );
            assert!(decode_info(bad).is_err(), "{bad}");
        }
    }

    proptest! {
        #[test]
        fn r5_round_trip(name in "\\PC{1,300}") {
            prop_assume!(!name.is_empty() && name.len() <= 1024);
            let enc = encode_file_name(&name).unwrap();
            prop_assert!(!enc.contains(' ') && !enc.contains('+'));
            prop_assert!(enc.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.~/%".contains(&b)));
            prop_assert_eq!(decode_file_name(&enc).unwrap(), name);
        }

        #[test]
        fn r5_info_round_trip(s in "\\PC{0,100}") {
            let enc = encode_info(&s);
            prop_assert!(!enc.contains('/') && !enc.contains(' ') && !enc.contains('+'));
            prop_assert_eq!(decode_info(&enc).unwrap(), s);
        }

        #[test]
        fn r6_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..2000)) {
            let s = String::from_utf8_lossy(&bytes);
            let _ = decode_file_name(&s);
            let _ = decode_info(&s);
            let _ = encode_file_name(&s);
        }
    }
}
