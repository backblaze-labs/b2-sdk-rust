mod common;

use b2_sdk::types::auth::AuthorizeAccountResponse;
use b2_sdk::types::bucket::ListBucketsResponse;
use b2_sdk::types::error_body::ErrorBody;
#[cfg(feature = "unstable-data-plane")]
use b2_sdk::types::file::{FileVersion, ListFileNamesResponse};
#[cfg(feature = "unstable-data-plane")]
use b2_sdk::types::upload::UploadUrlResponse;
use b2_sdk::types::{BucketType, Capability, ContentSha1, Sha1Digest};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

/// Deserialize `v` as the type behind `name` and re-serialize it.
fn roundtrip(name: &str, v: &Value) -> Value {
    fn go<T: DeserializeOwned + Serialize>(v: &Value) -> Value {
        serde_json::to_value(serde_json::from_value::<T>(v.clone()).unwrap()).unwrap()
    }
    match name {
        n if n.starts_with("authorize_account") => go::<AuthorizeAccountResponse>(v),
        #[cfg(feature = "unstable-data-plane")]
        "upload_url" => {
            // This response contains a credential and intentionally cannot be serialized.
            // Reconstruct only the synthetic fixture after checking the decoded fields.
            let response: UploadUrlResponse = serde_json::from_value(v.clone()).unwrap();
            json!({
                "bucketId": response.bucket_id,
                "uploadUrl": response.upload_url,
                "authorizationToken": response.authorization_token.expose(),
            })
        }
        #[cfg(feature = "unstable-data-plane")]
        "upload_file" => go::<FileVersion>(v),
        #[cfg(feature = "unstable-data-plane")]
        "list_file_names" => go::<ListFileNamesResponse>(v),
        "list_buckets" => go::<ListBucketsResponse>(v),
        "error" => go::<ErrorBody>(v),
        n => panic!("unmapped fixture {n}"),
    }
}

fn serialized_fixture(name: &str, mut wire: Value) -> Value {
    // Authorization responses deserialize the bearer token but omit it on ordinary serialization.
    if name.starts_with("authorize_account") {
        wire.as_object_mut().unwrap().remove("authorizationToken");
    }
    wire
}

fn enabled_wire_fixtures() -> impl Iterator<Item = &'static str> {
    common::FIXTURES.iter().copied().filter(|name| {
        cfg!(feature = "unstable-data-plane")
            || !matches!(*name, "upload_url" | "upload_file" | "list_file_names")
    })
}

/// Adds an unknown field to every JSON object except free-form string maps.
fn inject(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, child) in m.iter_mut() {
                if k != "fileInfo" && k != "bucketInfo" {
                    inject(child);
                }
            }
            m.insert("futureField2027".into(), json!({"nested": true}));
        }
        Value::Array(a) => a.iter_mut().for_each(inject),
        _ => {}
    }
}

#[test]
fn r7_fixtures_round_trip() {
    for name in enabled_wire_fixtures() {
        let orig = common::json(name);
        assert_eq!(
            roundtrip(name, &orig),
            serialized_fixture(name, orig.clone()),
            "{name}"
        );
    }
}

#[test]
fn r7_fixtures_contain_no_credentials() {
    for name in common::FIXTURES {
        let t = common::text(name);
        for (i, _) in t.match_indices("K00").chain(t.match_indices("005")) {
            let tail: String = t[i + 3..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            assert!(tail.len() < 10, "{name}: credential-like token at byte {i}");
        }
    }
}

#[test]
fn r3_unknown_fields_are_ignored() {
    for name in enabled_wire_fixtures() {
        let orig = common::json(name);
        let mut injected = orig.clone();
        inject(&mut injected);
        assert_ne!(injected, orig, "{name}: injection must change the input");
        assert_eq!(
            roundtrip(name, &injected),
            serialized_fixture(name, orig),
            "{name}"
        );
    }
}

#[test]
fn r4_unknown_capability_round_trips() {
    let mut v = common::json("authorize_account_master");
    v["apiInfo"]["storageApi"]["allowed"]["capabilities"]
        .as_array_mut()
        .unwrap()
        .push(json!("writeQuantumBuckets"));
    let parsed: AuthorizeAccountResponse = serde_json::from_value(v.clone()).unwrap();
    assert!(
        parsed
            .api_info
            .storage_api
            .allowed
            .capabilities
            .contains(&Capability::Unknown("writeQuantumBuckets".into()))
    );
    assert_eq!(parsed.authorization_token, v["authorizationToken"]);
    assert_eq!(
        serde_json::to_value(&parsed).unwrap(),
        serialized_fixture("authorize_account_master", v)
    );
}

#[test]
fn r4_unknown_bucket_type_round_trips() {
    let t: BucketType = serde_json::from_value(json!("quantum")).unwrap();
    assert_eq!(t, BucketType::Unknown("quantum".into()));
    assert_eq!(serde_json::to_value(&t).unwrap(), json!("quantum"));
}

// B2 v4 (https://www.backblaze.com/apidocs/b2-authorize-account) puts key
// restrictions in storageApi.allowed. Partner API details are an optional sibling.
fn documented_authorize(name: &str) -> AuthorizeAccountResponse {
    let mut wire = common::json(name);
    let storage = &wire["apiInfo"]["storageApi"];
    for key in [
        "storageApi",
        "infoType",
        "capabilities",
        "bucketId",
        "bucketName",
    ] {
        assert!(storage.get(key).is_none(), "unexpected storage field {key}");
    }
    wire["apiInfo"]["groupsApi"] = json!({
        "groupsApiUrl": "https://api000.backblazeb2.com",
        "infoType": "groupsApi",
        "capabilities": ["all"]
    });
    serde_json::from_value(wire).unwrap()
}

#[test]
fn v4_authorize_master() {
    let m = documented_authorize("authorize_account_master");
    let s = &m.api_info.storage_api;
    assert_eq!(m.account_id.as_str(), "0123456789ab");
    assert_eq!(m.application_key_expiration_timestamp, None);
    assert_eq!(s.api_url, "https://api000.backblazeb2.com");
    assert_eq!(s.download_url, "https://f000.backblazeb2.com");
    assert_eq!(s.s3_api_url, "https://s3.us-west-000.backblazeb2.com");
    assert_eq!(s.recommended_part_size, 100_000_000);
    assert_eq!(s.absolute_minimum_part_size, 5_000_000);
    assert!(s.allowed.capabilities.contains(&Capability::ListKeys));
    assert_eq!(s.allowed.buckets, None);
    assert_eq!(s.allowed.name_prefix, None);
}

#[test]
fn v4_authorize_restricted_populates_public_allowed_scope() {
    let one = documented_authorize("authorize_account_single_bucket");
    assert_eq!(
        one.api_info.storage_api.allowed.capabilities,
        [
            Capability::ListFiles,
            Capability::ReadFiles,
            Capability::WriteFiles
        ]
    );
    let b = one.api_info.storage_api.allowed.buckets.as_ref().unwrap();
    assert_eq!(b.len(), 1);
    assert_eq!(b[0].id.as_str(), "4a48fe8875c6214145260818");
    assert_eq!(b[0].name.as_deref(), Some("example-bucket"));
    assert_eq!(
        one.api_info.storage_api.allowed.name_prefix.as_deref(),
        Some("photos/")
    );
    assert_eq!(
        one.application_key_expiration_timestamp.unwrap().0,
        1_893_456_000_000
    );

    let multi = documented_authorize("authorize_account_multi_bucket");
    let names: Vec<_> = multi
        .api_info
        .storage_api
        .allowed
        .buckets
        .unwrap()
        .into_iter()
        .map(|b| b.name)
        .collect();
    assert_eq!(
        names,
        [
            Some("example-bucket-a".into()),
            Some("example-bucket-b".into())
        ]
    );

    let del = documented_authorize("authorize_account_deleted_bucket");
    let b = del.api_info.storage_api.allowed.buckets.unwrap();
    assert_eq!(b[0].name, None);
}

#[test]
fn r9_error_body() {
    let e: ErrorBody = serde_json::from_value(common::json("error")).unwrap();
    assert_eq!(e.status, Some(401));
    assert_eq!(e.code.as_deref(), Some("bad_auth_token"));
    assert_eq!(e.message.as_deref(), Some("Authorization token is invalid"));

    let e: ErrorBody = serde_json::from_str(r#"{"status":503,"extra":[1]}"#).unwrap();
    assert_eq!((e.status, e.code, e.message), (Some(503), None, None));
}

#[test]
fn r2_sha1_known_answers() {
    for (input, hex) in [
        (&b"abc"[..], "a9993e364706816aba3e25717850c26c9cd0d89d"),
        (&b""[..], "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
    ] {
        let d = Sha1Digest::from_hex(hex).unwrap();
        assert_eq!(d.0.as_slice(), Sha1::digest(input).as_slice());
        assert_eq!(d.to_string(), hex);
    }
}

#[test]
fn r2_sha1_rejects_bad_input() {
    let ok = "a9993e364706816aba3e25717850c26c9cd0d89d";
    assert!(Sha1Digest::from_hex(&ok[..39]).is_err());
    assert!(Sha1Digest::from_hex(&format!("{ok}0")).is_err());
    assert!(Sha1Digest::from_hex(&ok.replace('a', "g")).is_err());
    assert!(Sha1Digest::from_hex(&ok.to_uppercase()).is_err());
    assert!(matches!(
        Sha1Digest::from_hex(""),
        Err(ref error) if error.kind() == b2_sdk::ErrorKind::Serialization
    ));
}

#[test]
fn r2_none_is_distinct_from_a_digest() {
    let list = common::json("list_file_names");
    let sha1 = |index: usize| {
        ContentSha1::parse(list["files"][index]["contentSha1"].as_str().unwrap()).unwrap()
    };
    assert!(matches!(sha1(0), ContentSha1::Digest(_)));
    assert_eq!(sha1(1), ContentSha1::None);
    assert_eq!(
        ContentSha1::parse("hex_digits_at_end").unwrap(),
        ContentSha1::HexDigitsAtEnd
    );
}

#[test]
fn unverified_sha1_round_trips_without_claiming_verified() {
    let digest = Sha1Digest::from_hex("a9993e364706816aba3e25717850c26c9cd0d89d").unwrap();
    let wire = "unverified:a9993e364706816aba3e25717850c26c9cd0d89d";
    assert_eq!(
        ContentSha1::parse(wire).unwrap(),
        ContentSha1::Unverified(digest)
    );
    assert_eq!(
        serde_json::to_string(&ContentSha1::Unverified(digest)).unwrap(),
        format!("\"{wire}\"")
    );
    assert!(ContentSha1::parse("unverified:not-a-digest").is_err());
}
