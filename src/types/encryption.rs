//! Readable server-side encryption mode and algorithm.
use super::EncryptionAlgorithm;
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeStruct};

/// Encryption reported for a file or bucket. Unknown modes remain readable.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Encryption {
    /// No reported encryption mode.
    None,
    /// Backblaze-managed server-side encryption.
    SseB2(EncryptionAlgorithm),
    /// Customer-managed server-side encryption.
    SseC(EncryptionAlgorithm),
    /// A mode this SDK version does not recognize.
    Unknown(String),
}

impl<'de> Deserialize<'de> for Encryption {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            mode: Option<String>,
            algorithm: Option<EncryptionAlgorithm>,
        }
        let wire = Wire::deserialize(deserializer)?;
        match wire.mode.as_deref() {
            None | Some("") | Some("none") => Ok(Self::None),
            Some("SSE-B2") => wire
                .algorithm
                .map(Self::SseB2)
                .ok_or_else(|| serde::de::Error::custom("missing SSE-B2 algorithm")),
            Some("SSE-C") => wire
                .algorithm
                .map(Self::SseC)
                .ok_or_else(|| serde::de::Error::custom("missing SSE-C algorithm")),
            Some(other) => Ok(Self::Unknown(other.to_owned())),
        }
    }
}
impl Serialize for Encryption {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (mode, algorithm) = match self {
            Self::None => ("none", None),
            Self::SseB2(algorithm) => ("SSE-B2", Some(algorithm)),
            Self::SseC(algorithm) => ("SSE-C", Some(algorithm)),
            Self::Unknown(mode) => (mode.as_str(), None),
        };
        let mut wire = serializer.serialize_struct("Encryption", 2)?;
        wire.serialize_field("mode", mode)?;
        wire.serialize_field("algorithm", &algorithm)?;
        wire.end()
    }
}

/// A settable bucket default encryption policy. Only SSE-B2/AES256 is currently supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultServerSideEncryption(());
impl DefaultServerSideEncryption {
    /// Use Backblaze-managed AES256 encryption as the bucket default.
    pub fn sse_b2() -> Self {
        Self(())
    }
}
impl Serialize for DefaultServerSideEncryption {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Encryption::SseB2(EncryptionAlgorithm::Aes256).serialize(serializer)
    }
}

pub(super) fn serialize_bucket_default<S: Serializer>(
    value: &Option<Encryption>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut envelope = serializer.serialize_struct("DefaultServerSideEncryptionResponse", 2)?;
    envelope.serialize_field("isClientAuthorizedToRead", &true)?;
    envelope.serialize_field("value", value)?;
    envelope.end()
}

pub(super) fn deserialize_bucket_default<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Encryption>, D::Error> {
    let Some(mut value) = Option::<serde_json::Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    if value.get("isClientAuthorizedToRead").is_some() {
        if value
            .get("isClientAuthorizedToRead")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        {
            return Ok(None);
        }
        value = value
            .get("value")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
    }
    if value.is_null() {
        return Ok(None);
    }
    let encryption: Encryption = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
    Ok(match encryption {
        Encryption::None => None,
        other => Some(other),
    })
}

impl TryFrom<Encryption> for DefaultServerSideEncryption {
    type Error = crate::Error;
    /// Converts a read-back value to a writable default only when it is SSE-B2/AES256.
    fn try_from(value: Encryption) -> Result<Self, Self::Error> {
        match value {
            Encryption::SseB2(EncryptionAlgorithm::Aes256) => Ok(Self::sse_b2()),
            _ => Err(crate::Error::invalid_config(
                "unsupported bucket default encryption",
            )),
        }
    }
}

#[cfg(test)]
#[path = "encryption_tests.rs"]
mod tests;
