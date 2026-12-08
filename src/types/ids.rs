//! ID newtypes, `Sha1Digest` and `B2TimestampMillis`. None converts implicitly from another ID or
//! from `&str`; construct through `new`, which rejects the empty string.

use super::CoreError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

macro_rules! id_newtype {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Wraps `value`, rejecting the empty string.
            pub fn new(value: impl Into<String>) -> Result<Self, CoreError> {
                let value = value.into();
                if value.is_empty() {
                    return Err(CoreError::InvalidConfig(
                        concat!(stringify!($name), " must not be empty").into(),
                    ));
                }
                Ok(Self(value))
            }

            /// The wire string.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                Self::new(s).map_err(serde::de::Error::custom)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_newtype!(
    /// A B2 account ID (`accountId`).
    AccountId
);
id_newtype!(
    /// A bucket ID (`bucketId`).
    BucketId
);
id_newtype!(
    /// A file version ID (`fileId`).
    FileId
);
id_newtype!(
    /// An application key ID (`applicationKeyId`).
    ApplicationKeyId
);
id_newtype!(
    /// A bucket name; distinct from `BucketId` so the two cannot be swapped.
    BucketName
);

/// A timestamp in integer milliseconds since the Unix epoch (`uploadTimestamp`,
/// `applicationKeyExpirationTimestamp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct B2TimestampMillis(pub i64);

/// A SHA-1 digest, parsed from and formatted as 40 lowercase hex characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sha1Digest(pub [u8; 20]);

impl Sha1Digest {
    /// Parses exactly 40 lowercase hex characters.
    pub fn from_hex(s: &str) -> Result<Self, CoreError> {
        let b = s.as_bytes();
        if b.len() != 40 {
            return Err(CoreError::Serialization(format!(
                "SHA-1 must be 40 hex characters, got {}",
                b.len()
            )));
        }
        let nibble = |c: u8| match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            _ => Err(CoreError::Serialization(
                "SHA-1 must be lowercase hex".into(),
            )),
        };
        let mut out = [0u8; 20];
        for (i, pair) in b.as_chunks::<2>().0.iter().enumerate() {
            out[i] = (nibble(pair[0])? << 4) | nibble(pair[1])?;
        }
        Ok(Self(out))
    }
}

impl fmt::Display for Sha1Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

/// The `contentSha1` of a file: a real digest, or one of B2's placeholders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ContentSha1 {
    /// A real digest.
    Digest(Sha1Digest),
    /// A reported SHA-1 that B2 has not verified against the content.
    Unverified(Sha1Digest),
    /// `none`: a large file, whose SHA-1 lives in the `large_file_sha1` file info entry.
    None,
    /// `hex_digits_at_end`: an upload-side marker, never a response value.
    HexDigitsAtEnd,
}

impl ContentSha1 {
    /// Parses a wire `contentSha1` value.
    pub fn parse(s: &str) -> Result<Self, CoreError> {
        match s {
            "none" => Ok(Self::None),
            "hex_digits_at_end" => Ok(Self::HexDigitsAtEnd),
            _ if s.starts_with("unverified:") => {
                Sha1Digest::from_hex(&s["unverified:".len()..]).map(Self::Unverified)
            }
            _ => Sha1Digest::from_hex(s).map(Self::Digest),
        }
    }
}

impl fmt::Display for ContentSha1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Digest(d) => d.fmt(f),
            Self::Unverified(d) => write!(f, "unverified:{d}"),
            Self::None => f.write_str("none"),
            Self::HexDigitsAtEnd => f.write_str("hex_digits_at_end"),
        }
    }
}

impl Serialize for ContentSha1 {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ContentSha1 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
#[path = "ids_tests.rs"]
mod tests;
