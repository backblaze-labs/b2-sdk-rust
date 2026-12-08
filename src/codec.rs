//! Percent-encoding for `X-Bz-File-Name` and `X-Bz-Info-*`.
//!
//! Unreserved bytes (`A-Za-z0-9-_.~`) stay literal; `/` stays literal in file names only; every
//! other byte becomes `%XX` (uppercase hex), so a space is always `%20`, never `+`. Decoding accepts
//! either hex case and maps a literal `+` to a space, matching blazer's `url.QueryUnescape`.

use crate::types::CoreError;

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

fn decode(s: &str) -> Result<String, CoreError> {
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
                    .ok_or_else(|| CoreError::InvalidConfig("malformed percent escape".into()))?;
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
    String::from_utf8(out)
        .map_err(|_| CoreError::InvalidConfig("decoded value is not UTF-8".into()))
}

fn check_name(name: &str) -> Result<(), CoreError> {
    if name.is_empty() {
        return Err(CoreError::InvalidConfig(
            "file name must not be empty".into(),
        ));
    }
    if name.len() > MAX_FILE_NAME_BYTES {
        return Err(CoreError::InvalidConfig(format!(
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
fn encode_name(name: &str) -> Result<String, CoreError> {
    check_name(name)?;
    Ok(encode(name, true))
}

/// Encodes a file name for `X-Bz-File-Name` or a download URL path. Rejects an empty name or one
/// over 1,024 UTF-8 bytes.
pub fn encode_file_name(name: &str) -> Result<String, CoreError> {
    encode_name(name)
}

/// Decodes an `X-Bz-File-Name` value, enforcing the same limits on the decoded name.
pub fn decode_file_name(encoded: &str) -> Result<String, CoreError> {
    let name = decode(encoded)?;
    check_name(&name)?;
    Ok(name)
}

/// Encodes an `X-Bz-Info-*` name or value; `/` is encoded as `%2F`.
pub fn encode_info(s: &str) -> String {
    encode(s, false)
}

/// Decodes an `X-Bz-Info-*` name or value.
pub fn decode_info(encoded: &str) -> Result<String, CoreError> {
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
            assert!(matches!(
                decode_info(encoded),
                Err(CoreError::InvalidConfig(message)) if message == expected
            ));
        }
    }

    #[test]
    fn decoded_file_name_cannot_be_empty_but_file_info_can() {
        assert_eq!(decode_info("").unwrap(), "");
        assert!(matches!(
            decode_file_name(""),
            Err(CoreError::InvalidConfig(message)) if message == "file name must not be empty"
        ));
    }
}
