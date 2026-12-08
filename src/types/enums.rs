//! Extensible string enums. Every enum has an `Unknown(String)` variant so a value added by B2
//! after this release round-trips unchanged instead of failing to parse.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $wire:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum $name {
            $($(#[$vmeta])* $variant,)+
            /// A value this SDK version does not know; preserved verbatim. Keep a wildcard arm
            /// when matching.
            Unknown(String),
        }

        impl $name {
            /// The wire string for this value.
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $wire,)+
                    Self::Unknown(s) => s,
                }
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> Self {
                match s.as_str() {
                    $($wire => Self::$variant,)+
                    _ => Self::Unknown(s),
                }
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                String::deserialize(d).map(Self::from)
            }
        }
    };
}

string_enum! {
    /// An application-key capability.
    Capability {
        /// `listKeys`
        ListKeys => "listKeys",
        /// `writeKeys`
        WriteKeys => "writeKeys",
        /// `deleteKeys`
        DeleteKeys => "deleteKeys",
        /// `listAllBucketNames`
        ListAllBucketNames => "listAllBucketNames",
        /// `listBuckets`
        ListBuckets => "listBuckets",
        /// `readBuckets`
        ReadBuckets => "readBuckets",
        /// `writeBuckets`
        WriteBuckets => "writeBuckets",
        /// `deleteBuckets`
        DeleteBuckets => "deleteBuckets",
        /// `readBucketRetentions`
        ReadBucketRetentions => "readBucketRetentions",
        /// `writeBucketRetentions`
        WriteBucketRetentions => "writeBucketRetentions",
        /// `readBucketEncryption`
        ReadBucketEncryption => "readBucketEncryption",
        /// `writeBucketEncryption`
        WriteBucketEncryption => "writeBucketEncryption",
        /// `readBucketReplications`
        ReadBucketReplications => "readBucketReplications",
        /// `writeBucketReplications`
        WriteBucketReplications => "writeBucketReplications",
        /// `readBucketNotifications`
        ReadBucketNotifications => "readBucketNotifications",
        /// `writeBucketNotifications`
        WriteBucketNotifications => "writeBucketNotifications",
        /// `listFiles`
        ListFiles => "listFiles",
        /// `readFiles`
        ReadFiles => "readFiles",
        /// `shareFiles`
        ShareFiles => "shareFiles",
        /// `writeFiles`
        WriteFiles => "writeFiles",
        /// `deleteFiles`
        DeleteFiles => "deleteFiles",
        /// `readFileLegalHolds`
        ReadFileLegalHolds => "readFileLegalHolds",
        /// `writeFileLegalHolds`
        WriteFileLegalHolds => "writeFileLegalHolds",
        /// `readFileRetentions`
        ReadFileRetentions => "readFileRetentions",
        /// `writeFileRetentions`
        WriteFileRetentions => "writeFileRetentions",
        /// `bypassGovernance`
        BypassGovernance => "bypassGovernance",
    }
}

string_enum! {
    /// A bucket's visibility type.
    BucketType {
        /// `allPublic`
        AllPublic => "allPublic",
        /// `allPrivate`
        AllPrivate => "allPrivate",
        /// `snapshot`
        Snapshot => "snapshot",
        /// `shared`
        Shared => "shared",
    }
}

string_enum! {
    /// A file version's `action`.
    FileAction {
        /// `start`: an unfinished large file.
        Start => "start",
        /// `upload`
        Upload => "upload",
        /// `hide`
        Hide => "hide",
        /// `folder`
        Folder => "folder",
        /// `copy`
        Copy => "copy",
    }
}

string_enum! {
    /// An Object Lock retention mode. Unknown response values are preserved.
    RetentionMode {
        /// Governance retention.
        Governance => "governance",
        /// Compliance retention, which cannot be shortened or removed.
        Compliance => "compliance",
    }
}

string_enum! {
    /// A file-version legal-hold value. Unknown response values are preserved.
    LegalHold {
        /// The version is held.
        On => "on",
        /// The version is not held.
        Off => "off",
    }
}

string_enum! {
    /// A server-side encryption algorithm reported by B2.
    EncryptionAlgorithm {
        /// AES with a 256-bit key.
        Aes256 => "AES256",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_capability_survives_a_wire_round_trip() {
        let wire = r#""futureCapability""#;
        let capability: Capability = serde_json::from_str(wire).unwrap();
        assert_eq!(capability, Capability::Unknown("futureCapability".into()));
        assert_eq!(capability.as_str(), "futureCapability");
        assert_eq!(serde_json::to_string(&capability).unwrap(), wire);
    }
}
