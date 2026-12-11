use super::*;
use crate::types::auth::AuthorizeAccountResponse;
use crate::types::bucket::ListBucketsResponse;
use crate::types::error_body::ErrorBody;
use crate::types::file_wire::ListFileNamesResponse;
#[cfg(feature = "unstable-data-plane")]
use crate::types::upload::UploadUrlResponse;

async fn raw(
    sim: &Simulator,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: impl Into<Bytes>,
) -> Response<Bytes> {
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        // from_bytes keeps opaque (non-ASCII) values constructible: http 1.6
        // rejects them through the &str path, which these tests rely on.
        b = b.header(*k, http::HeaderValue::from_bytes(v.as_bytes()).unwrap());
    }
    sim.execute(b.body(body.into()).unwrap()).await.unwrap()
}

async fn api(sim: &Simulator, op: &str, body: Value) -> Response<Bytes> {
    raw(
        sim,
        "POST",
        &format!("/b2api/v4/{op}"),
        &[("authorization", TOKEN)],
        body.to_string(),
    )
    .await
}

fn json_of(r: &Response<Bytes>) -> Value {
    serde_json::from_slice(r.body()).unwrap()
}

fn code(r: &Response<Bytes>) -> String {
    json_of(r)["code"].as_str().unwrap().to_string()
}

async fn upload(sim: &Simulator, bucket: &BucketId, name: &str, data: &[u8]) -> Response<Bytes> {
    upload_with(sim, bucket, name, data, &hex_sha1(data), &[]).await
}

async fn upload_with(
    sim: &Simulator,
    bucket: &BucketId,
    name: &str,
    data: &[u8],
    sha: &str,
    extra: &[(&str, &str)],
) -> Response<Bytes> {
    let enc = codec::encode_file_name(name).unwrap();
    let length = data.len().to_string();
    let mut headers = vec![
        ("authorization", UPLOAD_TOKEN),
        ("x-bz-file-name", enc.as_str()),
        ("x-bz-content-sha1", sha),
        ("content-type", "text/plain"),
        ("content-length", length.as_str()),
    ];
    headers.extend_from_slice(extra);
    raw(
        sim,
        "POST",
        &format!("/upload/file/{bucket}"),
        &headers,
        data.to_vec(),
    )
    .await
}

async fn download(
    sim: &Simulator,
    bucket: &str,
    name: &str,
    method: &str,
    range: Option<&str>,
) -> Response<Bytes> {
    let mut h = vec![("authorization", TOKEN)];
    if let Some(r) = range {
        h.push(("range", r));
    }
    let path = format!("/file/{bucket}/{}", codec::encode_file_name(name).unwrap());
    raw(sim, method, &path, &h, Bytes::new()).await
}

#[tokio::test]
async fn configured_simulator_authorization_wire_response() {
    let sim = Simulator::with_credentials("key-id", "secret");
    let r = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_authorize_account",
        &[("authorization", "Basic a2V5LWlkOnNlY3JldA==")],
        Bytes::new(),
    )
    .await;
    assert_eq!(r.status().as_u16(), 200);
    let wire: Value = serde_json::from_slice(r.body()).unwrap();
    let storage = &wire["apiInfo"]["storageApi"];
    assert!(storage.get("storageApi").is_none());
    assert!(storage.get("capabilities").is_none());
    assert!(
        storage["allowed"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("listBuckets"))
    );
    let a: AuthorizeAccountResponse = serde_json::from_value(wire).unwrap();
    let s = &a.api_info.storage_api;
    assert_eq!(s.absolute_minimum_part_size, 5_000_000);
    assert_eq!(s.recommended_part_size, 100_000_000);
    assert_eq!(a.authorization_token, TOKEN);
    assert!(s.allowed.buckets.is_none() && s.allowed.name_prefix.is_none());
    assert!(s.api_url.starts_with("http://b2sim.invalid"));
}

#[tokio::test]
async fn configured_simulator_client_checks_credential_order() {
    let sim = Simulator::with_credentials("key-id", "secret");
    let options = || {
        crate::ClientOptions::new()
            .with_transport(std::sync::Arc::new(sim.clone()))
            .with_danger_accept_any_host()
    };
    assert!(
        crate::Client::new("key-id", "secret", options())
            .await
            .is_ok()
    );
    let error = crate::Client::new("secret", "key-id", options())
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(401));
}

#[test]
fn r1_documents_current_credential_tests() {
    for doc in [
        include_str!("../../docs/product-specs/features/client-simulator/spec.md"),
        include_str!("../../docs/exec-plans/active/client-simulator/plan.md"),
    ] {
        for name in [
            "configured_simulator_authorization_wire_response",
            "simulator_rejects_swapped_basic_credentials",
            "configured_simulator_client_checks_credential_order",
        ] {
            assert!(doc.contains(&format!("`{name}`")), "missing {name}");
        }
        assert!(!doc.contains("`client_authorizes_against_simulator`"));
        assert!(!doc.contains("`configured_simulator_rejects_swapped_basic_credentials`"));
    }
}

#[tokio::test]
async fn simulator_rejects_swapped_basic_credentials() {
    let sim = Simulator::with_credentials("key-id", "secret");
    let response = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_authorize_account",
        &[("authorization", "Basic c2VjcmV0OmtleS1pZA==")],
        Bytes::new(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(code(&response), "unauthorized");
}

#[tokio::test]
async fn configured_simulator_rejects_account_token_for_part_upload() {
    let sim = Simulator::with_credentials("key-id", "secret");
    let account = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_authorize_account",
        &[("authorization", "Basic a2V5LWlkOnNlY3JldA==")],
        Bytes::new(),
    )
    .await;
    assert_eq!(account.status(), StatusCode::OK);
    let account_token = json_of(&account)["authorizationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    let bucket = sim.seed("part-token-bucket");
    let started = raw(
        &sim,
        "POST",
        "/b2api/v4/b2_start_large_file",
        &[("authorization", &account_token)],
        json!({"bucketId": bucket, "fileName": "parts", "contentType": "text/plain"}).to_string(),
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK);
    let file_id = json_of(&started)["fileId"].as_str().unwrap().to_owned();
    let endpoint = raw(
        &sim,
        "POST",
        "/b2api/v4/b2_get_upload_part_url",
        &[("authorization", &account_token)],
        json!({"fileId": file_id}).to_string(),
    )
    .await;
    assert_eq!(endpoint.status(), StatusCode::OK);
    let part_token = json_of(&endpoint)["authorizationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(part_token, account_token);
    let file_endpoint = raw(
        &sim,
        "POST",
        "/b2api/v4/b2_get_upload_url",
        &[("authorization", &account_token)],
        json!({"bucketId": bucket}).to_string(),
    )
    .await;
    let upload_token = json_of(&file_endpoint)["authorizationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(part_token, upload_token);

    let path = format!("/upload/part/{file_id}");
    let sha = hex_sha1(b"abc");
    let wrong = raw(
        &sim,
        "POST",
        &path,
        &[
            ("authorization", &account_token),
            ("x-bz-part-number", "1"),
            ("x-bz-content-sha1", &sha),
            ("content-length", "3"),
        ],
        b"abc".to_vec(),
    )
    .await;
    assert_eq!(
        (wrong.status().as_u16(), code(&wrong)),
        (401, "bad_auth_token".into())
    );
    let parts = raw(
        &sim,
        "POST",
        "/b2api/v4/b2_list_parts",
        &[("authorization", &account_token)],
        json!({"fileId": file_id}).to_string(),
    )
    .await;
    assert!(json_of(&parts)["parts"].as_array().unwrap().is_empty());

    let accepted = raw(
        &sim,
        "POST",
        &path,
        &[
            ("authorization", &part_token),
            ("x-bz-part-number", "1"),
            ("x-bz-content-sha1", &sha),
            ("content-length", "3"),
        ],
        b"abc".to_vec(),
    )
    .await;
    assert_eq!(accepted.status(), StatusCode::OK);
}

#[tokio::test]
async fn configured_simulator_rejects_account_token_for_file_upload() {
    let sim = Simulator::with_credentials("key-id", "secret");
    let account = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_authorize_account",
        &[("authorization", "Basic a2V5LWlkOnNlY3JldA==")],
        Bytes::new(),
    )
    .await;
    let account_token = json_of(&account)["authorizationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    let bucket = sim.seed("file-token-bucket");
    let endpoint = raw(
        &sim,
        "POST",
        "/b2api/v4/b2_get_upload_url",
        &[("authorization", &account_token)],
        json!({"bucketId": bucket}).to_string(),
    )
    .await;
    assert_eq!(endpoint.status(), StatusCode::OK);
    let upload_token = json_of(&endpoint)["authorizationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(upload_token, account_token);
    let path = format!("/upload/file/{bucket}");
    let sha = hex_sha1(b"abc");
    let headers = |token: &str| {
        vec![
            ("authorization", token.to_owned()),
            ("x-bz-file-name", "f".to_owned()),
            ("x-bz-content-sha1", sha.clone()),
            ("content-type", "text/plain".to_owned()),
            ("content-length", "3".to_owned()),
        ]
    };
    let wrong_headers = headers(&account_token);
    let wrong_headers: Vec<_> = wrong_headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let wrong = raw(&sim, "POST", &path, &wrong_headers, b"abc".to_vec()).await;
    assert_eq!(
        (wrong.status().as_u16(), code(&wrong)),
        (401, "bad_auth_token".into())
    );
    assert_eq!(
        download(&sim, "file-token-bucket", "f", "GET", None)
            .await
            .status(),
        404
    );

    let correct_headers = headers(&upload_token);
    let correct_headers: Vec<_> = correct_headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let accepted = raw(&sim, "POST", &path, &correct_headers, b"abc".to_vec()).await;
    assert_eq!(accepted.status(), StatusCode::OK);
}

#[tokio::test]
async fn configured_simulator_rejects_upload_without_content_type() {
    let sim = Simulator::with_credentials("key-id", "secret");
    let account = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_authorize_account",
        &[("authorization", "Basic a2V5LWlkOnNlY3JldA==")],
        Bytes::new(),
    )
    .await;
    assert_eq!(account.status(), StatusCode::OK);
    let account_token = json_of(&account)["authorizationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    let bucket = sim.seed("missing-content-type");
    let endpoint = raw(
        &sim,
        "POST",
        "/b2api/v4/b2_get_upload_url",
        &[("authorization", &account_token)],
        json!({"bucketId": bucket}).to_string(),
    )
    .await;
    assert_eq!(endpoint.status(), StatusCode::OK);
    let upload_token = json_of(&endpoint)["authorizationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    let sha = hex_sha1(b"abc");
    let response = raw(
        &sim,
        "POST",
        &format!("/upload/file/{bucket}"),
        &[
            ("authorization", &upload_token),
            ("x-bz-file-name", "f"),
            ("x-bz-content-sha1", &sha),
            ("content-length", "3"),
        ],
        b"abc".to_vec(),
    )
    .await;
    assert_eq!(
        (response.status().as_u16(), code(&response)),
        (400, "bad_request".into())
    );
    assert_eq!(
        download(&sim, "missing-content-type", "f", "GET", None)
            .await
            .status(),
        404
    );
}

#[tokio::test]
async fn simulator_rejects_declared_upload_lengths() {
    let sim = Simulator::new();
    let bucket = sim.seed("wrong-length");
    let sha = hex_sha1(b"abc");
    for length in [None, Some("2"), Some("invalid"), Some("4")] {
        let mut headers = vec![
            ("authorization", UPLOAD_TOKEN),
            ("x-bz-file-name", "f"),
            ("x-bz-content-sha1", sha.as_str()),
            ("content-type", "text/plain"),
        ];
        if let Some(length) = length {
            headers.push(("content-length", length));
        }
        let response = raw(
            &sim,
            "POST",
            &format!("/upload/file/{bucket}"),
            &headers,
            b"abc".to_vec(),
        )
        .await;
        assert_eq!(
            (response.status().as_u16(), code(&response)),
            (400, "bad_request".into())
        );
        assert_eq!(
            download(&sim, "wrong-length", "f", "GET", None)
                .await
                .status(),
            404
        );
    }
}

#[tokio::test]
async fn simulator_rejects_wrong_part_length() {
    let sim = Simulator::new();
    let bucket = sim.seed("wrong-part-length");
    let file_id = start_large(&sim, &bucket, "f").await;
    let sha = hex_sha1(b"abc");
    let response = raw(
        &sim,
        "POST",
        &format!("/upload/part/{file_id}"),
        &[
            ("authorization", PART_TOKEN),
            ("x-bz-part-number", "1"),
            ("x-bz-content-sha1", &sha),
            ("content-length", "2"),
        ],
        b"abc".to_vec(),
    )
    .await;
    assert_eq!(
        (response.status().as_u16(), code(&response)),
        (400, "bad_request".into())
    );
    let parts = api(&sim, "b2_list_parts", json!({"fileId":file_id})).await;
    assert!(json_of(&parts)["parts"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn simulator_rejects_wrong_methods() {
    let sim = Simulator::new();
    let bucket = sim.seed("wrong-method");
    let response = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_get_upload_url",
        &[("authorization", TOKEN)],
        json!({"bucketId":bucket}).to_string(),
    )
    .await;
    assert_eq!(
        (response.status().as_u16(), code(&response)),
        (405, "method_not_allowed".into())
    );
    let response = raw(
        &sim,
        "POST",
        "/b2api/v4/b2_authorize_account",
        &[("authorization", "Basic a2V5LWlkOnNlY3JldA==")],
        Bytes::new(),
    )
    .await;
    assert_eq!(
        (response.status().as_u16(), code(&response)),
        (405, "method_not_allowed".into())
    );
}

#[tokio::test]
async fn simulator_rejects_large_file_start_without_content_type() {
    let sim = Simulator::new();
    let bucket = sim.seed("missing-large-type");
    let response = api(
        &sim,
        "b2_start_large_file",
        json!({"bucketId":bucket,"fileName":"f"}),
    )
    .await;
    assert_eq!(
        (response.status().as_u16(), code(&response)),
        (400, "bad_request".into())
    );
    let unfinished = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket}),
    )
    .await;
    assert!(json_of(&unfinished)["files"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn wrong_key_still_authorizes_documented_non_enforcement() {
    let sim = Simulator::new();
    let r = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_authorize_account",
        &[("authorization", concat!("Basic ", "d3Jvbmc6d3Jvbmc="))],
        Bytes::new(),
    )
    .await;
    assert_eq!(r.status().as_u16(), 200);
    let r = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_authorize_account",
        &[],
        Bytes::new(),
    )
    .await;
    assert_eq!(
        (r.status().as_u16(), code(&r).as_str()),
        (401, "unauthorized")
    );
}

#[tokio::test]
async fn missing_token_is_rejected_with_401() {
    let sim = Simulator::new();
    let r = raw(&sim, "POST", "/b2api/v4/b2_list_buckets", &[], "{}").await;
    assert_eq!(
        (r.status().as_u16(), code(&r).as_str()),
        (401, "bad_auth_token")
    );
    let r = raw(
        &sim,
        "POST",
        "/b2api/v4/b2_list_buckets",
        &[("authorization", "nope")],
        "{}",
    )
    .await;
    assert_eq!(r.status().as_u16(), 401);
}

#[tokio::test]
async fn upload_then_download_round_trips_bytes() {
    let sim = Simulator::new();
    let bucket = sim.seed("bk");
    let r = upload_with(
        &sim,
        &bucket,
        "dir/a b.txt",
        b"abc",
        &hex_sha1(b"abc"),
        &[("x-bz-info-color", "red%2Fblue")],
    )
    .await;
    assert_eq!(r.status().as_u16(), 200);
    let v: FileVersion = serde_json::from_slice(r.body()).unwrap();
    assert_eq!(v.content_length, 3);

    for method in ["GET", "HEAD"] {
        let d = download(&sim, "bk", "dir/a b.txt", method, None).await;
        assert_eq!(d.status(), 200);
        let h = d.headers();
        assert_eq!(h["content-length"], "3");
        assert_eq!(h["x-bz-content-sha1"], hex_sha1(b"abc").as_str());
        assert_eq!(h["x-bz-file-id"], v.file_id.as_str());
        assert_eq!(h["x-bz-file-name"], "dir/a%20b.txt");
        assert_eq!(h["x-bz-info-color"], "red%2Fblue");
        let expected: &[u8] = if method == "GET" { b"abc" } else { b"" };
        assert_eq!(d.body().as_ref(), expected);
    }

    // hex_digits_at_end trailer.
    let mut body = b"xyz".to_vec();
    body.extend_from_slice(hex_sha1(b"xyz").as_bytes());
    let r = upload_with(&sim, &bucket, "t.txt", &body, "hex_digits_at_end", &[]).await;
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(
        download(&sim, "bk", "t.txt", "GET", None)
            .await
            .body()
            .as_ref(),
        b"xyz"
    );
}

#[tokio::test]
async fn sha1_mismatch_is_rejected() {
    let sim = Simulator::new();
    let bucket = sim.seed("bk");
    let r = upload_with(&sim, &bucket, "a", b"abc", &hex_sha1(b"other"), &[]).await;
    assert_eq!(
        (r.status().as_u16(), code(&r).as_str()),
        (400, "bad_request")
    );
    let mut body = b"abc".to_vec();
    body.extend_from_slice(hex_sha1(b"zzz").as_bytes());
    let r = upload_with(&sim, &bucket, "a", &body, "hex_digits_at_end", &[]).await;
    assert_eq!(r.status().as_u16(), 400);
    assert_eq!(download(&sim, "bk", "a", "GET", None).await.status(), 404);
}

#[tokio::test]
async fn download_by_id_keeps_historical_version() {
    let sim = Simulator::new();
    let bucket = sim.seed("bk");
    let v1: FileVersion =
        serde_json::from_slice(upload(&sim, &bucket, "f", b"one").await.body()).unwrap();
    upload(&sim, &bucket, "f", b"two").await;
    assert_eq!(
        download(&sim, "bk", "f", "GET", None).await.body().as_ref(),
        b"two"
    );
    let r = raw(
        &sim,
        "GET",
        &format!("/b2api/v4/b2_download_file_by_id?fileId={}", v1.file_id),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(r.body().as_ref(), b"one");
}

async fn start_large(sim: &Simulator, bucket: &BucketId, name: &str) -> String {
    let r = api(
        sim,
        "b2_start_large_file",
        json!({"bucketId": bucket, "fileName": name, "contentType": "text/plain"}),
    )
    .await;
    assert_eq!(r.status().as_u16(), 200);
    json_of(&r)["fileId"].as_str().unwrap().to_string()
}

async fn put_part(sim: &Simulator, file_id: &str, n: &str, data: &[u8]) -> Response<Bytes> {
    let sha = hex_sha1(data);
    let length = data.len().to_string();
    raw(
        sim,
        "POST",
        &format!("/upload/part/{file_id}"),
        &[
            ("authorization", PART_TOKEN),
            ("x-bz-part-number", n),
            ("x-bz-content-sha1", &sha),
            ("content-length", &length),
        ],
        data.to_vec(),
    )
    .await
}

#[tokio::test]
async fn multipart_and_range_download() {
    let sim = Simulator::new();
    let bucket = sim.seed("bk");
    let id = start_large(&sim, &bucket, "big").await;
    let url = api(&sim, "b2_get_upload_part_url", json!({"fileId": id})).await;
    assert_eq!(
        json_of(&url)["uploadUrl"],
        format!("{ORIGIN}/upload/part/{id}")
    );
    let p1 = vec![b'a'; MIN_PART];
    let p2 = b"tail-bytes".to_vec();
    assert_eq!(put_part(&sim, &id, "1", &p1).await.status(), 200);
    assert_eq!(put_part(&sim, &id, "2", &p2).await.status(), 200);
    let r = api(
        &sim,
        "b2_finish_large_file",
        json!({"fileId": id, "partSha1Array": [hex_sha1(&p1), hex_sha1(&p2)]}),
    )
    .await;
    assert_eq!(r.status().as_u16(), 200);
    let v: FileVersion = serde_json::from_slice(r.body()).unwrap();
    assert_eq!(v.content_sha1, ContentSha1::None);
    assert_eq!(v.content_length as usize, p1.len() + p2.len());

    let total = p1.len() + p2.len();
    let d = download(
        &sim,
        "bk",
        "big",
        "GET",
        Some(&format!("bytes={}-", MIN_PART - 2)),
    )
    .await;
    assert_eq!(d.status(), 206);
    assert_eq!(
        d.headers()["content-range"],
        format!("bytes {}-{}/{total}", MIN_PART - 2, total - 1).as_str()
    );
    assert_eq!(d.body().as_ref(), [b"aa".as_slice(), &p2].concat());
    // End clipped to the file size.
    let d = download(
        &sim,
        "bk",
        "big",
        "GET",
        Some(&format!("bytes={}-{}", total - 3, total + 100)),
    )
    .await;
    assert_eq!(
        d.headers()["content-range"],
        format!("bytes {}-{}/{total}", total - 3, total - 1).as_str()
    );
    let d = download(&sim, "bk", "big", "GET", Some(&format!("bytes={total}-"))).await;
    assert_eq!(
        (d.status().as_u16(), code(&d).as_str()),
        (416, "range_not_satisfiable")
    );
}

#[tokio::test]
async fn multipart_limits_are_enforced() {
    let sim = Simulator::new();
    let bucket = sim.seed("bk");
    let id = start_large(&sim, &bucket, "big").await;
    assert_eq!(put_part(&sim, &id, "0", b"x").await.status(), 400);
    assert_eq!(put_part(&sim, &id, "10001", b"x").await.status(), 400);

    // One part: finish fails.
    put_part(&sim, &id, "1", b"only").await;
    let fin = |sha: Vec<String>| json!({"fileId": id, "partSha1Array": sha});
    assert_eq!(
        api(&sim, "b2_finish_large_file", fin(vec![hex_sha1(b"only")]))
            .await
            .status(),
        400
    );

    // Short non-final part: finish fails.
    put_part(&sim, &id, "2", b"last").await;
    assert_eq!(
        api(
            &sim,
            "b2_finish_large_file",
            fin(vec![hex_sha1(b"only"), hex_sha1(b"last")])
        )
        .await
        .status(),
        400
    );

    // Mismatched hash.
    let big = vec![b'b'; MIN_PART];
    put_part(&sim, &id, "1", &big).await;
    assert_eq!(
        api(
            &sim,
            "b2_finish_large_file",
            fin(vec![hex_sha1(b"wrong"), hex_sha1(b"last")])
        )
        .await
        .status(),
        400
    );
    // Missing hash.
    assert_eq!(
        api(&sim, "b2_finish_large_file", fin(vec![hex_sha1(&big)]))
            .await
            .status(),
        400
    );

    // Still unfinished: the corrected finish succeeds, then cancel of another is discarded.
    assert_eq!(download(&sim, "bk", "big", "GET", None).await.status(), 404);
    assert_eq!(
        api(
            &sim,
            "b2_finish_large_file",
            fin(vec![hex_sha1(&big), hex_sha1(b"last")])
        )
        .await
        .status(),
        200
    );

    let id2 = start_large(&sim, &bucket, "gone").await;
    assert_eq!(
        api(&sim, "b2_cancel_large_file", json!({"fileId": id2}))
            .await
            .status(),
        200
    );
    assert_eq!(put_part(&sim, &id2, "1", b"x").await.status(), 400);
}

#[tokio::test]
async fn delimiter_pagination_includes_folder_at_next_page_boundary() {
    let sim = Simulator::new();
    let bucket = sim.seed("bk");
    for name in ["a", "b/file", "c"] {
        upload(&sim, &bucket, name, b"x").await;
    }
    for operation in ["b2_list_file_names", "b2_list_file_versions"] {
        let mut cursor: Option<String> = None;
        let mut names = Vec::new();
        for _ in 0..4 {
            let mut request = json!({"bucketId": bucket, "delimiter": "/", "maxFileCount": 1});
            if let Some(name) = &cursor {
                request["startFileName"] = json!(name);
            }
            let response = api(&sim, operation, request).await;
            assert_eq!(response.status(), 200);
            let page = json_of(&response);
            names.extend(
                page["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| f["fileName"].as_str().unwrap().to_owned()),
            );
            cursor = page["nextFileName"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert!(cursor.is_none(), "pagination did not terminate");
        assert_eq!(names, ["a", "b/", "c"], "{operation}");
    }
}

#[tokio::test]
async fn list_paginates_and_delete_removes() {
    let sim = Simulator::new();
    let bucket = sim.seed("bk");
    for n in ["b", "a/1", "a/2", "c"] {
        upload(&sim, &bucket, n, n.as_bytes()).await;
    }
    let v2: FileVersion =
        serde_json::from_slice(upload(&sim, &bucket, "c", b"c2").await.body()).unwrap();

    let list = |extra: Value| {
        let mut body = json!({"bucketId": bucket});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };
    let r = api(&sim, "b2_list_file_names", list(json!({"maxFileCount": 2}))).await;
    let page: ListFileNamesResponse = serde_json::from_slice(r.body()).unwrap();
    let names: Vec<_> = page.files.iter().map(|f| f.file_name.as_str()).collect();
    assert_eq!(names, ["a/1", "a/2"]);
    assert_eq!(page.next_file_name.as_deref(), Some("b"));
    let r = api(
        &sim,
        "b2_list_file_names",
        list(json!({"startFileName": "b"})),
    )
    .await;
    let page: ListFileNamesResponse = serde_json::from_slice(r.body()).unwrap();
    assert_eq!(page.files.len(), 2, "one entry per name");
    assert!(page.next_file_name.is_none());

    let r = api(&sim, "b2_list_file_names", list(json!({"prefix": "a/"}))).await;
    assert_eq!(json_of(&r)["files"].as_array().unwrap().len(), 2);
    let r = api(&sim, "b2_list_file_names", list(json!({"delimiter": "/"}))).await;
    let names: Vec<String> = json_of(&r)["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["fileName"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["a/", "b", "c"]);

    let r = api(
        &sim,
        "b2_list_file_versions",
        list(json!({"startFileName": "c"})),
    )
    .await;
    let j = json_of(&r);
    let files = j["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["fileId"], v2.file_id.as_str(), "newest first");
    assert!(j["nextFileId"].is_null());
    let r = api(
        &sim,
        "b2_list_file_versions",
        list(json!({"startFileName": "c", "maxFileCount": 1})),
    )
    .await;
    let j = json_of(&r);
    let (nn, ni) = (j["nextFileName"].clone(), j["nextFileId"].clone());
    let r = api(
        &sim,
        "b2_list_file_versions",
        list(json!({"startFileName": nn, "startFileId": ni})),
    )
    .await;
    assert_eq!(json_of(&r)["files"].as_array().unwrap().len(), 1);

    let info = api(&sim, "b2_get_file_info", json!({"fileId": v2.file_id})).await;
    assert_eq!(info.status(), 200);
    let r = api(
        &sim,
        "b2_delete_file_version",
        json!({"fileId": v2.file_id, "fileName": "c"}),
    )
    .await;
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(
        api(&sim, "b2_get_file_info", json!({"fileId": v2.file_id}))
            .await
            .status(),
        404
    );
    assert_eq!(
        download(&sim, "bk", "c", "GET", None).await.body().as_ref(),
        b"c"
    );
}

#[tokio::test]
async fn unsupported_endpoint_returns_501_and_is_recorded() {
    let sim = Simulator::new();
    let ops = ["b2_something_new"];
    for op in ops {
        let r = api(&sim, op, json!({})).await;
        assert_eq!(r.status().as_u16(), 501, "{op}");
        let e: ErrorBody = serde_json::from_slice(r.body()).unwrap();
        assert_eq!(e.code.as_deref(), Some("unsupported_operation"));
        assert!(e.message.unwrap().contains(op));
        let get = raw(
            &sim,
            "GET",
            &format!("/b2api/v4/{op}"),
            &[("authorization", TOKEN)],
            Bytes::new(),
        )
        .await;
        assert_eq!(
            (get.status().as_u16(), code(&get)),
            (501, "unsupported_operation".into())
        );
        assert_eq!(sim.calls()[op], 2);
    }
}

#[tokio::test]
async fn non_v4_path_returns_404() {
    let sim = Simulator::new();
    for p in ["/b2api/v3/b2_list_buckets", "/elsewhere"] {
        let r = raw(&sim, "POST", p, &[("authorization", TOKEN)], "{}").await;
        assert_eq!((r.status().as_u16(), code(&r).as_str()), (404, "not_found"));
    }
    assert_eq!(sim.calls().values().sum::<u64>(), 2);
}

#[tokio::test]
async fn seed_buckets_and_calls_inspection() {
    let sim = Simulator::new();
    let a = sim.seed("zeta");
    assert_eq!(sim.seed("zeta"), a, "idempotent");
    sim.seed("alpha");
    assert_eq!(sim.buckets(), ["alpha", "zeta"]);
    let b = sim.seed("alpha");
    upload(&sim, &b, "f", b"x").await;
    upload(&sim, &b, "g", b"x").await;
    download(&sim, "alpha", "f", "GET", None).await;
    let id = start_large(&sim, &b, "l").await;
    put_part(&sim, &id, "1", b"x").await;
    // Rejected requests count too.
    raw(&sim, "POST", "/b2api/v4/b2_list_buckets", &[], "{}").await;
    let c = sim.calls();
    assert_eq!(c["b2_upload_file"], 2);
    assert_eq!(c["b2_download_file_by_name"], 1);
    assert_eq!(c["b2_upload_part"], 1);
    assert_eq!(c["b2_start_large_file"], 1);
    assert_eq!(c["b2_list_buckets"], 1);
}

#[tokio::test]
async fn scripted_503_then_success_exercises_retry() {
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_list_buckets",
        1,
        503,
        "service_unavailable",
        "try later",
    )]);
    let r = api(&sim, "b2_list_buckets", json!({})).await;
    assert_eq!(
        (r.status().as_u16(), code(&r).as_str()),
        (503, "service_unavailable")
    );
    assert_eq!(api(&sim, "b2_list_buckets", json!({})).await.status(), 200);
    assert_eq!(sim.calls()["b2_list_buckets"], 2);
}

#[tokio::test]
async fn scripted_401_expired_token_exercises_refresh() {
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_list_buckets",
        2,
        401,
        "expired_auth_token",
        "expired",
    )]);
    assert_eq!(api(&sim, "b2_list_buckets", json!({})).await.status(), 200);
    let r = api(&sim, "b2_list_buckets", json!({})).await;
    assert_eq!(
        (r.status().as_u16(), code(&r).as_str()),
        (401, "expired_auth_token")
    );
    let a = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_authorize_account",
        &[("authorization", concat!("Basic ", "eDp5"))],
        Bytes::new(),
    )
    .await;
    assert_eq!(a.status(), 200);
    assert_eq!(api(&sim, "b2_list_buckets", json!({})).await.status(), 200);
}

#[tokio::test]
async fn every_fixture_response_parses_with_core_types() {
    let sim = Simulator::new();
    let a = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_authorize_account",
        &[("authorization", concat!("Basic ", "eDp5"))],
        Bytes::new(),
    )
    .await;
    serde_json::from_slice::<AuthorizeAccountResponse>(a.body()).unwrap();
    let bucket = sim.seed("bk");
    let l = api(&sim, "b2_list_buckets", json!({})).await;
    serde_json::from_slice::<ListBucketsResponse>(l.body()).unwrap();
    #[cfg(feature = "unstable-data-plane")]
    {
        let u = api(&sim, "b2_get_upload_url", json!({"bucketId": bucket})).await;
        serde_json::from_slice::<UploadUrlResponse>(u.body()).unwrap();
    }
    let f = upload(&sim, &bucket, "f", b"x").await;
    serde_json::from_slice::<FileVersion>(f.body()).unwrap();
    let n = api(&sim, "b2_list_file_names", json!({"bucketId": bucket})).await;
    serde_json::from_slice::<ListFileNamesResponse>(n.body()).unwrap();
    let e = api(&sim, "b2_hide_file", json!({})).await;
    serde_json::from_slice::<ErrorBody>(e.body()).unwrap();
    // The fixtures themselves still parse (drift on either side fails here).
    serde_json::from_str::<AuthorizeAccountResponse>(AUTHORIZE_TEMPLATE).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_uploads_to_simulator() {
    let sim = Simulator::new();
    let bucket = sim.seed("bk");
    let mut tasks = Vec::new();
    for i in 0..16 {
        let (sim, bucket) = (sim.clone(), bucket.clone());
        tasks.push(tokio::spawn(async move {
            let name = format!("f{i:02}");
            assert_eq!(
                upload(&sim, &bucket, &name, name.as_bytes()).await.status(),
                200
            );
            let d = download(&sim, "bk", &name, "GET", None).await;
            assert_eq!(d.body().as_ref(), name.as_bytes());
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(sim.calls()["b2_upload_file"], 16);
    let r = api(&sim, "b2_list_file_names", json!({"bucketId": bucket})).await;
    assert_eq!(json_of(&r)["files"].as_array().unwrap().len(), 16);
}

#[tokio::test]
async fn rejected_bucket_create_leaves_name_available() {
    let sim = Simulator::new();
    let create = json!({
        "accountId": ACCOUNT_ID,
        "bucketName": "atomic-create",
        "bucketType": "allPrivate",
    });
    let mut invalid = create.clone();
    invalid["defaultServerSideEncryption"] = json!({"mode": "SSE-C", "algorithm": "AES256"});
    let response = api(&sim, "b2_create_bucket", invalid).await;
    assert_eq!(response.status(), 400);
    assert_eq!(
        json_of(&response)["message"],
        "unsupported default encryption"
    );

    let listed = api(&sim, "b2_list_buckets", json!({"accountId": ACCOUNT_ID})).await;
    assert_eq!(listed.status(), 200);
    let retry = api(&sim, "b2_create_bucket", create).await;
    assert_eq!(
        (json_of(&listed)["buckets"].clone(), retry.status().as_u16()),
        (json!([]), 200),
        "the rejected bucket must be absent from the listing and its name must be reusable",
    );
}

#[tokio::test]
async fn bucket_error_responses_match_b2_shape() {
    let sim = Simulator::new();
    let r = api(
        &sim,
        "b2_create_bucket",
        json!({"bucketName": "bk", "bucketType": "allPrivate"}),
    )
    .await;
    assert_eq!(r.status().as_u16(), 200);
    let b: Bucket = serde_json::from_slice(r.body()).unwrap();
    let r = api(
        &sim,
        "b2_create_bucket",
        json!({"bucketName": "bk", "bucketType": "allPrivate"}),
    )
    .await;
    assert_eq!(
        (r.status().as_u16(), code(&r).as_str()),
        (409, "duplicate_bucket_name")
    );
    let r = api(
        &sim,
        "b2_update_bucket",
        json!({"bucketId": "nope", "bucketType": "allPublic"}),
    )
    .await;
    assert_eq!(
        (r.status().as_u16(), code(&r).as_str()),
        (400, "bad_bucket_id")
    );
    let r = api(
        &sim,
        "b2_update_bucket",
        json!({"bucketId": b.bucket_id, "ifRevisionIs": 99}),
    )
    .await;
    assert_eq!(r.status().as_u16(), 409);
    let r = api(
        &sim,
        "b2_update_bucket",
        json!({"bucketId": b.bucket_id, "ifRevisionIs": 1, "bucketType": "allPublic"}),
    )
    .await;
    let b2: Bucket = serde_json::from_slice(r.body()).unwrap();
    assert_eq!((b2.revision, b2.bucket_type), (2, BucketType::AllPublic));

    upload(&sim, &b.bucket_id, "f", b"x").await;
    let r = api(&sim, "b2_delete_bucket", json!({"bucketId": b.bucket_id})).await;
    assert_eq!(r.status().as_u16(), 400);
    assert_eq!(
        download(&sim, "bk", "f", "GET", None).await.status(),
        200,
        "files preserved"
    );
    let id = start_large(&sim, &sim.seed("other"), "l").await;
    let other = sim.seed("other");
    assert_eq!(
        api(&sim, "b2_delete_bucket", json!({"bucketId": other}))
            .await
            .status(),
        400
    );
    api(&sim, "b2_cancel_large_file", json!({"fileId": id})).await;
    assert_eq!(
        api(&sim, "b2_delete_bucket", json!({"bucketId": other}))
            .await
            .status(),
        200
    );
}

#[tokio::test]
async fn application_keys_create_list_paginate_and_delete_without_secret_echo() {
    let sim = Simulator::new();
    let bucket = sim.seed("keys-test");
    let create = |name: &str| json!({"accountId": ACCOUNT_ID, "keyName": name, "capabilities": ["readFiles"], "bucketId": bucket, "validDurationInSeconds": 120});
    let before_create = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
    let first = raw(
        &sim,
        "POST",
        "/b2api/v3/b2_create_key",
        &[("authorization", TOKEN)],
        create("first").to_string(),
    )
    .await;
    assert_eq!(first.status(), 200);
    let first_json = json_of(&first);
    let first_id = first_json["applicationKeyId"].as_str().unwrap();
    let secret = first_json["applicationKey"].as_str().unwrap();
    assert!(!secret.is_empty());
    assert_eq!(first_json["bucketId"], bucket.as_str());
    let expiration = u128::from(first_json["expirationTimestamp"].as_u64().unwrap());
    let after_create = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
    assert!((before_create + 120_000..=after_create + 120_000).contains(&expiration));
    let second = raw(
        &sim,
        "POST",
        "/b2api/v3/b2_create_key",
        &[("authorization", TOKEN)],
        create("second").to_string(),
    )
    .await;
    assert_eq!(second.status(), 200);
    let second_json = json_of(&second);
    let second_id = second_json["applicationKeyId"].as_str().unwrap();
    assert_ne!(first_id, second_id);
    let page = api(
        &sim,
        "b2_list_keys",
        json!({"accountId": ACCOUNT_ID, "maxKeyCount": 1}),
    )
    .await;
    assert_eq!(page.status(), 200);
    let page_json = json_of(&page);
    assert_eq!(page_json["keys"].as_array().unwrap().len(), 1);
    assert_eq!(page_json["keys"][0]["applicationKeyId"], first_id);
    assert_eq!(page_json["keys"][0]["bucketIds"], json!([bucket]));
    assert!(page_json["keys"][0].get("bucketId").is_none());
    assert!(page_json["keys"][0].get("applicationKey").is_none());
    assert!(!String::from_utf8_lossy(page.body()).contains(secret));
    let cursor = page_json["nextApplicationKeyId"].as_str().unwrap();
    let next = api(
        &sim,
        "b2_list_keys",
        json!({"accountId": ACCOUNT_ID, "maxKeyCount": 1, "startApplicationKeyId": cursor}),
    )
    .await;
    assert_eq!(json_of(&next)["keys"][0]["applicationKeyId"], second_id);
    assert!(json_of(&next)["nextApplicationKeyId"].is_null());
    let deleted = api(&sim, "b2_delete_key", json!({"applicationKeyId": first_id})).await;
    assert_eq!(deleted.status(), 200);
    assert_eq!(json_of(&deleted)["bucketIds"], json!([bucket]));
    assert!(json_of(&deleted).get("bucketId").is_none());
    assert!(json_of(&deleted).get("applicationKey").is_none());
    let missing = api(&sim, "b2_delete_key", json!({"applicationKeyId": first_id})).await;
    assert_eq!(missing.status(), 200);
    assert_eq!(json_of(&missing), json_of(&deleted));
    let remaining = api(&sim, "b2_list_keys", json!({"accountId": ACCOUNT_ID})).await;
    assert_eq!(json_of(&remaining)["keys"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn application_key_invalid_bucket_scope_does_not_create_a_key() {
    let sim = Simulator::new();
    let bucket = sim.seed("keys-scope");
    let invalid = api(&sim, "b2_create_key", json!({"accountId": ACCOUNT_ID, "keyName": "bad", "capabilities": ["readFiles"], "bucketIds": [bucket, "missing"]})).await;
    assert_eq!(invalid.status(), 400);
    assert_eq!(code(&invalid), "bad_bucket_id");
    let page = api(&sim, "b2_list_keys", json!({"accountId": ACCOUNT_ID})).await;
    assert_eq!(page.status(), 200);
    assert!(json_of(&page)["keys"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn application_key_multi_bucket_scope_round_trips_and_rejects_duplicates() {
    let sim = Simulator::new();
    let first = sim.seed("scope-first");
    let second = sim.seed("scope-second");
    let request = json!({"accountId": ACCOUNT_ID, "keyName": "multi", "capabilities": ["readFiles"], "bucketIds": [first, second], "namePrefix": "prefix/"});
    let created = api(&sim, "b2_create_key", request).await;
    assert_eq!(created.status(), 200);
    let created_json = json_of(&created);
    let key_id = created_json["applicationKeyId"].as_str().unwrap();
    assert_eq!(created_json["bucketIds"], json!([first, second]));
    assert_eq!(created_json["namePrefix"], "prefix/");
    let listed = api(&sim, "b2_list_keys", json!({"accountId": ACCOUNT_ID})).await;
    assert_eq!(
        json_of(&listed)["keys"][0]["bucketIds"],
        json!([first, second])
    );
    let duplicate = api(&sim, "b2_create_key", json!({"accountId": ACCOUNT_ID, "keyName": "bad", "capabilities": [], "bucketIds": [first, first]})).await;
    assert_eq!(duplicate.status(), 400);
    let listed = api(&sim, "b2_list_keys", json!({"accountId": ACCOUNT_ID})).await;
    assert_eq!(json_of(&listed)["keys"].as_array().unwrap().len(), 1);
    assert_eq!(json_of(&listed)["keys"][0]["applicationKeyId"], key_id);
}

#[tokio::test]
async fn application_key_creation_rejects_scope_fields_for_wrong_api_version() {
    let sim = Simulator::new();
    let bucket = sim.seed("scope-version");
    let v4_legacy = api(&sim, "b2_create_key", json!({"accountId": ACCOUNT_ID, "keyName": "legacy", "capabilities": [], "bucketId": bucket})).await;
    assert_eq!(v4_legacy.status(), 400);
    let v3_multi = raw(&sim, "POST", "/b2api/v3/b2_create_key", &[("authorization", TOKEN)], json!({"accountId": ACCOUNT_ID, "keyName": "multi", "capabilities": [], "bucketIds": [bucket]}).to_string()).await;
    assert_eq!(v3_multi.status(), 400);
    let page = api(&sim, "b2_list_keys", json!({"accountId": ACCOUNT_ID})).await;
    assert!(json_of(&page)["keys"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn application_key_name_accepts_exactly_one_to_one_hundred_characters() {
    let sim = Simulator::new();
    for (name, status) in [
        (String::new(), StatusCode::BAD_REQUEST),
        ("a".repeat(101), StatusCode::BAD_REQUEST),
        ("a".repeat(100), StatusCode::OK),
    ] {
        let response = api(
            &sim,
            "b2_create_key",
            json!({"accountId":ACCOUNT_ID, "keyName":name, "capabilities":["listFiles"]}),
        )
        .await;
        assert_eq!(response.status(), status, "name length {}", name.len());
        if status == StatusCode::OK {
            assert_eq!(json_of(&response)["keyName"], name);
        } else {
            assert_eq!(json_of(&response)["message"], "invalid keyName");
        }
    }
    let response = api(
        &sim,
        "b2_list_keys",
        json!({"accountId":ACCOUNT_ID, "maxKeyCount":1}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let listed = json_of(&response);
    assert_eq!(listed["keys"].as_array().unwrap().len(), 1);
    assert_eq!(listed["keys"][0]["keyName"], "a".repeat(100));
    assert!(listed["nextApplicationKeyId"].is_null());
}

#[tokio::test]
async fn application_key_listing_defaults_to_one_hundred_results() {
    let sim = Simulator::new();
    for number in 0..101 {
        let response = api(&sim, "b2_create_key", json!({"accountId": ACCOUNT_ID, "keyName": format!("key-{number}"), "capabilities": []})).await;
        assert_eq!(response.status(), 200);
    }
    let page = api(&sim, "b2_list_keys", json!({"accountId": ACCOUNT_ID})).await;
    let page = json_of(&page);
    assert_eq!(page["keys"].as_array().unwrap().len(), 100);
    assert!(page["nextApplicationKeyId"].is_string());
}

#[tokio::test]
async fn hide_markers_preserve_versions_and_control_visible_names() {
    let sim = Simulator::new();
    let bucket = sim.seed("hide-test");
    let uploaded = upload(&sim, &bucket, "report", b"original").await;
    let original = json_of(&uploaded)["fileId"].as_str().unwrap().to_string();
    assert_eq!(
        upload(&sim, &bucket, "report-other", b"neighbor")
            .await
            .status(),
        200
    );
    let first = api(
        &sim,
        "b2_hide_file",
        json!({"bucketId": bucket, "fileName": "report"}),
    )
    .await;
    assert_eq!(first.status(), 200);
    let first_id = json_of(&first)["fileId"].as_str().unwrap().to_string();
    assert_eq!(json_of(&first)["action"], "hide");
    assert_eq!(
        json_of(&first)["contentType"],
        "application/x-bz-hide-marker"
    );
    assert_eq!(json_of(&first)["bucketId"], bucket.as_str());
    assert!(json_of(&first)["contentSha1"].is_null());
    let second = api(
        &sim,
        "b2_hide_file",
        json!({"bucketId": bucket, "fileName": "report"}),
    )
    .await;
    assert_eq!(second.status(), 400);
    assert_eq!(code(&second), "already_hidden");
    assert_eq!(
        download(&sim, "hide-test", "report", "GET", None)
            .await
            .status(),
        404
    );
    let names = api(&sim, "b2_list_file_names", json!({"bucketId": bucket})).await;
    let names = json_of(&names);
    assert_eq!(names["files"].as_array().unwrap().len(), 1);
    assert_eq!(names["files"][0]["fileName"], "report-other");
    let versions = api(
        &sim,
        "b2_list_file_versions",
        json!({"bucketId": bucket, "prefix": "report"}),
    )
    .await;
    let versions = json_of(&versions);
    assert_eq!(versions["files"][0]["fileId"], first_id);
    assert_eq!(versions["files"][0]["action"], "hide");
    assert!(versions["files"][0]["contentSha1"].is_null());
    assert_eq!(
        versions["files"][0]["contentType"],
        "application/x-bz-hide-marker"
    );
    assert_eq!(versions["files"][1]["fileId"], original);
    assert_eq!(
        api(
            &sim,
            "b2_delete_file_version",
            json!({"fileId": first_id, "fileName": "report"})
        )
        .await
        .status(),
        200
    );
    assert_eq!(
        download(&sim, "hide-test", "report", "GET", None)
            .await
            .body()
            .as_ref(),
        b"original"
    );
    assert_eq!(
        download(&sim, "hide-test", "report-other", "GET", None)
            .await
            .body()
            .as_ref(),
        b"neighbor"
    );
}

#[tokio::test]
async fn hide_missing_file_does_not_create_a_marker() {
    let sim = Simulator::new();
    let bucket = sim.seed("hide-missing");
    let response = api(
        &sim,
        "b2_hide_file",
        json!({"bucketId": bucket, "fileName": "missing"}),
    )
    .await;
    assert_eq!(response.status(), 404);
    assert_eq!(code(&response), "not_found");
    let too_long = api(
        &sim,
        "b2_hide_file",
        json!({"bucketId": bucket, "fileName": "x".repeat(1025)}),
    )
    .await;
    assert_eq!(too_long.status(), 400);
    assert_eq!(code(&too_long), "bad_request");
    let versions = api(&sim, "b2_list_file_versions", json!({"bucketId": bucket})).await;
    assert!(json_of(&versions)["files"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn simulator_copy_file_preserves_or_replaces_metadata_and_validates_ranges() {
    let sim = Simulator::new();
    let source_bucket = sim.seed("copy-source");
    let target_bucket = sim.seed("copy-target");
    let upload = upload_with(
        &sim,
        &source_bucket,
        "source",
        b"abcdef",
        &hex_sha1(b"abcdef"),
        &[("x-bz-info-color", "red")],
    )
    .await;
    let source = json_of(&upload)["fileId"].as_str().unwrap().to_string();
    let copied = api(&sim, "b2_copy_file", json!({"sourceFileId": source, "destinationBucketId": target_bucket, "fileName":"copied", "metadataDirective":"COPY", "range":"bytes=1-3"})).await;
    assert_eq!(copied.status(), 200);
    let value = json_of(&copied);
    assert_eq!(value["contentLength"], 3);
    assert_eq!(value["fileInfo"]["color"], "red");
    assert_eq!(
        download(&sim, "copy-target", "copied", "GET", None)
            .await
            .body()
            .as_ref(),
        b"bcd"
    );
    let replacement = api(&sim, "b2_copy_file", json!({"sourceFileId": source, "destinationBucketId": target_bucket, "fileName":"replacement", "metadataDirective":"REPLACE", "contentType":"application/json", "fileInfo":{"new":"yes"}})).await;
    assert_eq!(replacement.status(), 200);
    let value = json_of(&replacement);
    assert_eq!(value["contentType"], "application/json");
    assert_eq!(value["fileInfo"], json!({"new":"yes"}));
    let oversize = api(&sim, "b2_copy_file", json!({"sourceFileId":source,"destinationBucketId":target_bucket,"fileName":"oversize","metadataDirective":"REPLACE","contentType":"text/plain","fileInfo":{"large":"x".repeat(7001)}})).await;
    assert_eq!(oversize.status(), 400);
    assert_eq!(
        download(&sim, "copy-target", "oversize", "GET", None)
            .await
            .status(),
        404
    );
    let invalid = api(&sim, "b2_copy_file", json!({"sourceFileId": source, "destinationBucketId": target_bucket, "fileName":"must-not-exist", "range":"bytes=8-9"})).await;
    assert_eq!(invalid.status(), 416);
    assert_eq!(code(&invalid), "range_not_satisfiable");
    assert_eq!(
        download(&sim, "copy-target", "must-not-exist", "GET", None)
            .await
            .status(),
        404
    );
    assert_eq!(
        download(&sim, "copy-source", "source", "GET", None)
            .await
            .body()
            .as_ref(),
        b"abcdef"
    );
}

#[tokio::test]
async fn simulator_rejects_invalid_copy_content_type_without_creating_version() {
    let sim = Simulator::new();
    let bucket = sim.seed("invalid-content-type");
    let uploaded = upload(&sim, &bucket, "source", b"original").await;
    let source = json_of(&uploaded)["fileId"].as_str().unwrap().to_string();
    let copied = api(
        &sim,
        "b2_copy_file",
        json!({
            "sourceFileId": source, "destinationBucketId": bucket,
            "fileName": "bad-copy", "metadataDirective": "REPLACE",
            "contentType": "text/plain\nx"
        }),
    )
    .await;
    assert_eq!(copied.status(), 400);
    assert_eq!(code(&copied), "bad_request");
    assert_eq!(
        download(&sim, "invalid-content-type", "bad-copy", "GET", None)
            .await
            .status(),
        404
    );
    let original = download(&sim, "invalid-content-type", "source", "GET", None).await;
    assert_eq!(original.status(), 200);
    assert_eq!(original.body().as_ref(), b"original");
}

#[tokio::test]
async fn simulator_rejects_invalid_multipart_content_type() {
    let sim = Simulator::new();
    let bucket = sim.seed("invalid-multipart");
    let response = api(
        &sim,
        "b2_start_large_file",
        json!({
            "bucketId": bucket, "fileName": "bad", "contentType": "text/plain\nx"
        }),
    )
    .await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "bad_request");
    let listing = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId": bucket}),
    )
    .await;
    assert!(json_of(&listing)["files"].as_array().unwrap().is_empty());
}

#[test]
fn simulator_response_rejects_invalid_content_type_without_panicking() {
    let response = respond(200, "text/plain\nx", Bytes::new());
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "bad_request");
}

#[tokio::test]
async fn simulator_copy_parts_finish_with_ordered_copied_bytes() {
    let sim = Simulator::new();
    let bucket = sim.seed("copy-parts");
    let data = vec![b'x'; MIN_PART];
    let upload = upload(&sim, &bucket, "source", &data).await;
    let source = json_of(&upload)["fileId"].as_str().unwrap().to_string();
    let started = api(&sim, "b2_start_large_file", json!({"bucketId": bucket, "fileName":"combined", "contentType":"text/plain", "fileInfo":{}})).await;
    let large = json_of(&started)["fileId"].as_str().unwrap().to_string();
    let first = api(
        &sim,
        "b2_copy_part",
        json!({"sourceFileId": source, "largeFileId": large, "partNumber":1}),
    )
    .await;
    assert_eq!(first.status(), 200);
    assert_eq!(json_of(&first)["contentLength"], MIN_PART);
    let last = api(
        &sim,
        "b2_copy_part",
        json!({"sourceFileId": source, "largeFileId": large, "partNumber":2, "range":"bytes=0-2"}),
    )
    .await;
    assert_eq!(last.status(), 200);
    assert_eq!(json_of(&last)["contentLength"], 3);
    let finish = api(
        &sim,
        "b2_finish_large_file",
        json!({"fileId": large, "partSha1Array":[hex_sha1(&data),hex_sha1(b"xxx")]}),
    )
    .await;
    assert_eq!(finish.status(), 200);
    let downloaded = download(&sim, "copy-parts", "combined", "GET", None).await;
    assert_eq!(downloaded.body().len(), MIN_PART + 3);
    assert!(downloaded.body().iter().all(|byte| *byte == b'x'));
}

#[tokio::test]
async fn simulator_copy_rejects_missing_or_wrong_source_customer_key() {
    let sim = Simulator::new();
    let bucket = sim.seed("copy-sse");
    let raw_key = [7_u8; 32];
    let key = STANDARD.encode(raw_key);
    let md5 = STANDARD.encode(Md5::digest(raw_key));
    let upload = upload_with(
        &sim,
        &bucket,
        "secret",
        b"data",
        &hex_sha1(b"data"),
        &[
            ("x-bz-server-side-encryption-customer-algorithm", "AES256"),
            ("x-bz-server-side-encryption-customer-key", &key),
            ("x-bz-server-side-encryption-customer-key-md5", &md5),
        ],
    )
    .await;
    assert_eq!(upload.status(), 200);
    let source = json_of(&upload)["fileId"].as_str().unwrap().to_string();
    let missing = api(
        &sim,
        "b2_copy_file",
        json!({"sourceFileId": source, "destinationBucketId": bucket, "fileName":"missing-key"}),
    )
    .await;
    assert_eq!(missing.status(), 403);
    let wrong_key = [8_u8; 32];
    let wrong = api(&sim, "b2_copy_file", json!({"sourceFileId":source,"destinationBucketId":bucket,"fileName":"wrong-key","sourceServerSideEncryption":{"mode":"SSE-C","algorithm":"AES256","customerKey":STANDARD.encode(wrong_key),"customerKeyMd5":STANDARD.encode(Md5::digest(wrong_key))}})).await;
    assert_eq!(wrong.status(), 403);
    let correct = api(&sim, "b2_copy_file", json!({"sourceFileId":source,"destinationBucketId":bucket,"fileName":"correct-key","sourceServerSideEncryption":{"mode":"SSE-C","algorithm":"AES256","customerKey":key,"customerKeyMd5":md5}})).await;
    assert_eq!(correct.status(), 200);
    assert_eq!(
        download(&sim, "copy-sse", "correct-key", "GET", None)
            .await
            .body()
            .as_ref(),
        b"data"
    );
}

#[tokio::test]
async fn simulator_copy_part_requires_matching_destination_customer_key() {
    let sim = Simulator::new();
    let bucket = sim.seed("copy-part-sse");
    let upload = upload(&sim, &bucket, "source", b"abc").await;
    let source = json_of(&upload)["fileId"].as_str().unwrap().to_string();
    let raw_key = [9_u8; 32];
    let key = STANDARD.encode(raw_key);
    let md5 = STANDARD.encode(Md5::digest(raw_key));
    let encryption =
        json!({"mode":"SSE-C","algorithm":"AES256","customerKey":key,"customerKeyMd5":md5});
    let started = api(&sim, "b2_start_large_file", json!({"bucketId":bucket,"fileName":"encrypted","contentType":"text/plain","fileInfo":{},"serverSideEncryption":encryption})).await;
    assert_eq!(started.status(), 200);
    let large = json_of(&started)["fileId"].as_str().unwrap().to_string();
    let missing = api(
        &sim,
        "b2_copy_part",
        json!({"sourceFileId":source,"largeFileId":large,"partNumber":1}),
    )
    .await;
    assert_eq!(missing.status(), 403);
    assert!(sim.lock().large[&large].parts.is_empty());
    let wrong_raw = [10_u8; 32];
    let wrong = api(&sim, "b2_copy_part", json!({"sourceFileId":source,"largeFileId":large,"partNumber":1,"destinationServerSideEncryption":{"mode":"SSE-C","algorithm":"AES256","customerKey":STANDARD.encode(wrong_raw),"customerKeyMd5":STANDARD.encode(Md5::digest(wrong_raw))}})).await;
    assert_eq!(wrong.status(), 403);
    assert!(sim.lock().large[&large].parts.is_empty());
    let correct = api(&sim, "b2_copy_part", json!({"sourceFileId":source,"largeFileId":large,"partNumber":1,"destinationServerSideEncryption":encryption})).await;
    assert_eq!(correct.status(), 200);
    assert_eq!(json_of(&correct)["contentSha1"], hex_sha1(b"abc"));
}

#[tokio::test]
async fn simulator_copy_rejects_malformed_destination_without_creating_a_version() {
    let sim = Simulator::new();
    let bucket = sim.seed("copy-invalid-destination");
    let source = upload(&sim, &bucket, "source", b"abc").await;
    let id = json_of(&source)["fileId"].as_str().unwrap().to_string();
    let response = api(
        &sim,
        "b2_copy_file",
        json!({"sourceFileId":id,"destinationBucketId":7,"fileName":"bad"}),
    )
    .await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "bad_request");
    let bad_directive = api(&sim, "b2_copy_file", json!({"sourceFileId":id,"destinationBucketId":bucket,"fileName":"bad-directive","metadataDirective":7})).await;
    assert_eq!(bad_directive.status(), 400);
    assert_eq!(code(&bad_directive), "bad_request");
    let versions = api(&sim, "b2_list_file_versions", json!({"bucketId":bucket})).await;
    assert_eq!(json_of(&versions)["files"].as_array().unwrap().len(), 1);
}

#[test]
fn simulator_copy_file_rejects_five_gigabytes_and_larger() {
    assert!(validate_copy_file_size(4_999_999_999).is_ok());
    let error = validate_copy_file_size(5_000_000_000).unwrap_err();
    assert_eq!(error.status(), 400);
    assert_eq!(code(&error), "source_too_large");
    assert_eq!(
        code(&validate_copy_file_size(u64::MAX).unwrap_err()),
        "source_too_large"
    );
}

#[tokio::test]
async fn simulator_copy_rejects_incomplete_customer_key_without_creating_version() {
    let sim = Simulator::new();
    let bucket = sim.seed("copy-incomplete-sse");
    let upload = upload(&sim, &bucket, "source", b"abc").await;
    let source = json_of(&upload)["fileId"].as_str().unwrap().to_string();
    let response = api(&sim, "b2_copy_file", json!({"sourceFileId":source,"destinationBucketId":bucket,"fileName":"bad","sourceServerSideEncryption":{"mode":"SSE-C"}})).await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "bad_request");
    let versions = api(&sim, "b2_list_file_versions", json!({"bucketId":bucket})).await;
    assert_eq!(json_of(&versions)["files"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn simulator_copy_part_rejects_incomplete_destination_encryption() {
    let sim = Simulator::new();
    let bucket = sim.seed("copy-part-incomplete");
    let upload = upload(&sim, &bucket, "source", b"abc").await;
    let source = json_of(&upload)["fileId"].as_str().unwrap().to_string();
    let started = api(
        &sim,
        "b2_start_large_file",
        json!({"bucketId":bucket,"fileName":"target","contentType":"text/plain","fileInfo":{}}),
    )
    .await;
    let large = json_of(&started)["fileId"].as_str().unwrap().to_string();
    let response = api(&sim, "b2_copy_part", json!({"sourceFileId":source,"largeFileId":large,"partNumber":1,"destinationServerSideEncryption":{"mode":"SSE-C"}})).await;
    assert_eq!(response.status(), 400);
    assert!(sim.lock().large[&large].parts.is_empty());
}

#[test]
fn simulator_copy_part_rejects_zero_or_more_than_five_gigabytes() {
    assert!(validate_copy_part_size(1).is_ok());
    assert!(validate_copy_part_size(5_000_000_000).is_ok());
    let empty = validate_copy_part_size(0).unwrap_err();
    assert_eq!(empty.status(), 400);
    assert_eq!(code(&empty), "bad_request");
    let oversize = validate_copy_part_size(5_000_000_001).unwrap_err();
    assert_eq!(oversize.status(), 400);
    assert_eq!(code(&oversize), "source_too_large");
}

#[tokio::test]
async fn simulator_download_token_is_bound_to_bucket_and_prefix() {
    let sim = Simulator::new();
    let bucket = sim.seed("auth-bucket");
    let other = sim.seed("other-bucket");
    assert_eq!(
        upload(&sim, &bucket, "docs/item", b"allowed")
            .await
            .status(),
        200
    );
    assert_eq!(
        upload(&sim, &bucket, "outside/item", b"outside")
            .await
            .status(),
        200
    );
    assert_eq!(
        upload(&sim, &other, "docs/item", b"other").await.status(),
        200
    );
    let response = api(
        &sim,
        "b2_get_download_authorization",
        json!({"bucketId":bucket,"fileNamePrefix":"docs/","validDurationInSeconds":60}),
    )
    .await;
    assert_eq!(response.status(), 200);
    let value = json_of(&response);
    let token = value["authorizationToken"].as_str().unwrap();
    assert_ne!(token, TOKEN);
    let allowed = raw(
        &sim,
        "GET",
        "/file/auth-bucket/docs/item",
        &[("authorization", token)],
        Bytes::new(),
    )
    .await;
    assert_eq!(allowed.status(), 200);
    assert_eq!(allowed.body().as_ref(), b"allowed");
    let via_query = raw(
        &sim,
        "GET",
        &format!("/file/auth-bucket/docs/item?Authorization={token}"),
        &[],
        Bytes::new(),
    )
    .await;
    assert_eq!(via_query.status(), 200);
    assert_eq!(via_query.body().as_ref(), b"allowed");
    let unbound_override = raw(
        &sim,
        "GET",
        &format!("/file/auth-bucket/docs/item?Authorization={token}&b2ContentDisposition=inline"),
        &[],
        Bytes::new(),
    )
    .await;
    assert_eq!(unbound_override.status(), 200);
    assert_eq!(unbound_override.headers()["content-disposition"], "inline");
    let denied_prefix = raw(
        &sim,
        "GET",
        "/file/auth-bucket/outside/item",
        &[("authorization", token)],
        Bytes::new(),
    )
    .await;
    assert_eq!(denied_prefix.status(), 401);
    assert_eq!(code(&denied_prefix), "unauthorized");
    let denied_bucket = raw(
        &sim,
        "GET",
        "/file/other-bucket/docs/item",
        &[("authorization", token)],
        Bytes::new(),
    )
    .await;
    assert_eq!(denied_bucket.status(), 401);
    assert_eq!(code(&denied_bucket), "unauthorized");
    let denied_api = raw(
        &sim,
        "POST",
        "/b2api/v4/b2_list_buckets",
        &[("authorization", token)],
        json!({"accountId":ACCOUNT_ID}).to_string(),
    )
    .await;
    assert_eq!(denied_api.status(), 401);
}

#[tokio::test]
async fn simulator_download_authorization_rejects_invalid_lifetimes_and_bucket() {
    let sim = Simulator::new();
    let bucket = sim.seed("auth-invalid");
    for lifetime in [0, 604_801] {
        let response = api(
            &sim,
            "b2_get_download_authorization",
            json!({"bucketId":bucket,"fileNamePrefix":"","validDurationInSeconds":lifetime}),
        )
        .await;
        assert_eq!(response.status(), 400);
        assert_eq!(code(&response), "bad_request");
    }
    let response = api(
        &sim,
        "b2_get_download_authorization",
        json!({"bucketId":"absent","fileNamePrefix":"","validDurationInSeconds":60}),
    )
    .await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "bad_bucket_id");
    let response = api(&sim, "b2_get_download_authorization", json!({"bucketId":bucket,"fileNamePrefix":"","validDurationInSeconds":60,"b2ContentDisposition":"attachment\r\nInjected: yes"})).await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "bad_request");
    let null_disposition = api(&sim, "b2_get_download_authorization", json!({"bucketId":bucket,"fileNamePrefix":"","validDurationInSeconds":60,"b2ContentDisposition":null})).await;
    assert_eq!(null_disposition.status(), 400);
    assert_eq!(code(&null_disposition), "bad_request");
    assert!(sim.lock().download_grants.is_empty());
}

#[tokio::test]
async fn simulator_download_token_enforces_expiry_disposition_and_read_methods() {
    let sim = Simulator::new();
    let start = std::time::Instant::now();
    sim.lock().set_now(start);
    let bucket = sim.seed("auth-scoped");
    assert_eq!(
        upload(&sim, &bucket, "folder/item", b"payload")
            .await
            .status(),
        200
    );
    let issued = api(&sim, "b2_get_download_authorization", json!({"bucketId":bucket,"fileNamePrefix":"folder/","validDurationInSeconds":60,"b2ContentDisposition":"attachment; filename=a b.txt"})).await;
    let token = json_of(&issued)["authorizationToken"]
        .as_str()
        .unwrap()
        .to_string();
    let path = format!(
        "/file/auth-scoped/folder/item?Authorization={token}&b2ContentDisposition=attachment%3B+filename%3Da+b.txt"
    );
    let allowed = raw(&sim, "GET", &path, &[], Bytes::new()).await;
    assert_eq!(allowed.status(), 200);
    assert_eq!(
        allowed.headers()["content-disposition"],
        "attachment; filename=a b.txt"
    );
    assert_eq!(
        raw(&sim, "HEAD", &path, &[], Bytes::new()).await.status(),
        200
    );
    assert_eq!(
        raw(&sim, "POST", &path, &[], Bytes::new()).await.status(),
        401
    );
    let missing_disposition = format!("/file/auth-scoped/folder/item?Authorization={token}");
    assert_eq!(
        raw(&sim, "GET", &missing_disposition, &[], Bytes::new())
            .await
            .status(),
        401
    );
    sim.lock()
        .set_now(start + std::time::Duration::from_secs(59));
    assert_eq!(
        raw(&sim, "GET", &path, &[], Bytes::new()).await.status(),
        200
    );
    sim.lock()
        .set_now(start + std::time::Duration::from_secs(60));
    let expired = raw(&sim, "GET", &path, &[], Bytes::new()).await;
    assert_eq!(expired.status(), 401);
    assert_eq!(code(&expired), "expired_auth_token");
}

#[tokio::test]
async fn simulator_debug_redacts_issued_download_tokens() {
    let sim = Simulator::new();
    let bucket = sim.seed("auth-debug");
    let issued = api(
        &sim,
        "b2_get_download_authorization",
        json!({"bucketId":bucket,"fileNamePrefix":"prefix/","validDurationInSeconds":60}),
    )
    .await;
    let issued = json_of(&issued);
    let token = issued["authorizationToken"].as_str().unwrap();
    let debug = format!("{sim:?}");
    assert!(debug.starts_with("Simulator"));
    assert!(!debug.contains(token));
}

#[tokio::test]
async fn simulator_download_token_uses_the_requested_short_lifetime() {
    let sim = Simulator::new();
    let start = std::time::Instant::now();
    sim.lock().set_now(start);
    let bucket = sim.seed("short-token");
    assert_eq!(upload(&sim, &bucket, "item", b"data").await.status(), 200);
    let issued = api(
        &sim,
        "b2_get_download_authorization",
        json!({"bucketId":bucket,"fileNamePrefix":"","validDurationInSeconds":2}),
    )
    .await;
    let token = json_of(&issued)["authorizationToken"]
        .as_str()
        .unwrap()
        .to_string();
    let path = format!("/file/short-token/item?Authorization={token}");
    sim.lock()
        .set_now(start + std::time::Duration::from_secs(1));
    assert_eq!(
        raw(&sim, "GET", &path, &[], Bytes::new()).await.status(),
        200
    );
    sim.lock()
        .set_now(start + std::time::Duration::from_secs(2));
    let expired = raw(&sim, "GET", &path, &[], Bytes::new()).await;
    assert_eq!(expired.status(), 401);
    assert_eq!(code(&expired), "expired_auth_token");
}

fn notification_rule(name: &str, prefix: &str) -> Value {
    json!({"name":name,"eventTypes":["b2:ObjectCreated:Upload"],"isEnabled":true,"objectNamePrefix":prefix,"targetConfiguration":{"targetType":"webhook","url":"https://example.invalid/hook"}})
}

#[tokio::test]
async fn simulator_notification_rules_replace_sort_clear_and_isolate_buckets() {
    let sim = Simulator::new();
    let first = sim.seed("notification-first");
    let second = sim.seed("notification-second");
    let request = || format!("/b2api/v4/b2_get_bucket_notification_rules?bucketId={first}");
    let initial = raw(
        &sim,
        "GET",
        &request(),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(initial.status(), 200);
    assert_eq!(json_of(&initial)["eventNotificationRules"], json!([]));
    let set = api(&sim,"b2_set_bucket_notification_rules",json!({"bucketId":first,"eventNotificationRules":[notification_rule("zeta","z/"),notification_rule("alpha","a/")]})).await;
    assert_eq!(set.status(), 200);
    let fetched = raw(
        &sim,
        "GET",
        &request(),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(fetched.status(), 200);
    let value = json_of(&fetched);
    assert_eq!(value["eventNotificationRules"][0]["name"], "alpha");
    assert_eq!(value["eventNotificationRules"][1]["name"], "zeta");
    let other = raw(
        &sim,
        "GET",
        &format!("/b2api/v4/b2_get_bucket_notification_rules?bucketId={second}"),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(json_of(&other)["eventNotificationRules"], json!([]));
    let cleared = api(
        &sim,
        "b2_set_bucket_notification_rules",
        json!({"bucketId":first,"eventNotificationRules":[]}),
    )
    .await;
    assert_eq!(cleared.status(), 200);
    let after = raw(
        &sim,
        "GET",
        &request(),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(json_of(&after)["eventNotificationRules"], json!([]));
}

#[tokio::test]
async fn simulator_notification_rejects_invalid_updates_without_mutation() {
    let sim = Simulator::new();
    let bucket = sim.seed("notification-atomic");
    let set = api(&sim,"b2_set_bucket_notification_rules",json!({"bucketId":bucket,"eventNotificationRules":[notification_rule("original","original/")]})).await;
    assert_eq!(set.status(), 200);
    let duplicate = api(&sim,"b2_set_bucket_notification_rules",json!({"bucketId":bucket,"eventNotificationRules":[notification_rule("same","a/"),notification_rule("same","b/")]})).await;
    assert_eq!(duplicate.status(), 400);
    let overlap = api(&sim,"b2_set_bucket_notification_rules",json!({"bucketId":bucket,"eventNotificationRules":[notification_rule("one","a/"),notification_rule("two","a/b/")]})).await;
    assert_eq!(overlap.status(), 400);
    assert_eq!(code(&overlap), "prefix_overlap");
    let mut invalid = notification_rule("invalid", "x/");
    invalid["targetConfiguration"]["url"] = json!("http://example.invalid/hook");
    let invalid = api(
        &sim,
        "b2_set_bucket_notification_rules",
        json!({"bucketId":bucket,"eventNotificationRules":[invalid]}),
    )
    .await;
    assert_eq!(invalid.status(), 400);
    assert_eq!(code(&invalid), "target_url_protocol_invalid");
    let fetched = raw(
        &sim,
        "GET",
        &format!("/b2api/v4/b2_get_bucket_notification_rules?bucketId={bucket}"),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(
        json_of(&fetched)["eventNotificationRules"][0]["name"],
        "original"
    );
    assert_eq!(
        json_of(&fetched)["eventNotificationRules"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn simulator_notification_validates_limits_secrets_and_wildcard_overlap() {
    let sim = Simulator::new();
    let bucket = sim.seed("notification-validation");
    let many: Vec<_> = (0..26)
        .map(|i| notification_rule(&format!("rule-{i}"), &format!("p{i}/")))
        .collect();
    let response = api(
        &sim,
        "b2_set_bucket_notification_rules",
        json!({"bucketId":bucket,"eventNotificationRules":many}),
    )
    .await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "too_many_event_notification_rules");
    let mut bad_secret = notification_rule("secret", "a/");
    bad_secret["targetConfiguration"]["hmacSha256SigningSecret"] = json!("too-short");
    let response = api(
        &sim,
        "b2_set_bucket_notification_rules",
        json!({"bucketId":bucket,"eventNotificationRules":[bad_secret]}),
    )
    .await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "signing_secret_invalid");
    let mut headers = notification_rule("headers", "b/");
    headers["targetConfiguration"]["customHeaders"] =
        json!([{"name":"X-Example","value":"one"},{"name":"x-example","value":"two"}]);
    let response = api(
        &sim,
        "b2_set_bucket_notification_rules",
        json!({"bucketId":bucket,"eventNotificationRules":[headers]}),
    )
    .await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "custom_header_name_conflict");
    let mut wildcard = notification_rule("wildcard", "docs/");
    wildcard["eventTypes"] = json!(["b2:ObjectCreated:*"]);
    let response = api(&sim,"b2_set_bucket_notification_rules",json!({"bucketId":bucket,"eventNotificationRules":[wildcard,notification_rule("upload","docs/sub/")]})).await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "prefix_overlap");
    let read = raw(
        &sim,
        "GET",
        &format!("/b2api/v4/b2_get_bucket_notification_rules?bucketId={bucket}"),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(json_of(&read)["eventNotificationRules"], json!([]));
}

#[tokio::test]
async fn simulator_accepts_notification_rule_and_header_limits() {
    let sim = Simulator::new();
    let bucket = sim.seed("notification-limits");
    let exact_headers: Vec<_> = (0..10)
        .map(|index| json!({"name":format!("X-Flag-{index}"), "value":"x"}))
        .collect();
    let mut rules: Vec<_> = (0..25)
        .map(|index| notification_rule(&format!("limit-{index:02}"), &format!("p{index}/")))
        .collect();
    rules[0]["eventTypes"] = json!(["b2:ObjectCreated:Upload", "b2:ObjectDeleted:Delete"]);
    rules[0]["targetConfiguration"]["customHeaders"] = json!(exact_headers);
    let response = api(
        &sim,
        "b2_set_bucket_notification_rules",
        json!({"bucketId":bucket, "eventNotificationRules":rules}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved = json_of(&response);
    assert_eq!(
        saved["eventNotificationRules"].as_array().unwrap().len(),
        25
    );
    assert_eq!(
        saved["eventNotificationRules"][0]["eventTypes"],
        rules[0]["eventTypes"]
    );
    assert_eq!(
        saved["eventNotificationRules"][0]["targetConfiguration"]["customHeaders"],
        json!(exact_headers)
    );

    // X-Flag contributes six bytes, a space encodes to three, and framing costs three.
    for (length, status) in [(2036, StatusCode::OK), (2037, StatusCode::BAD_REQUEST)] {
        let mut rule = notification_rule("header-bytes", "p/");
        rule["targetConfiguration"]["customHeaders"] =
            json!([{"name":"X-Flag", "value":format!("{} ", "x".repeat(length))}]);
        let response = api(
            &sim,
            "b2_set_bucket_notification_rules",
            json!({"bucketId":bucket, "eventNotificationRules":[rule]}),
        )
        .await;
        assert_eq!(response.status(), status, "value length {length}");
        if status == StatusCode::OK {
            assert_eq!(
                json_of(&response)["eventNotificationRules"][0]["targetConfiguration"]["customHeaders"],
                rule["targetConfiguration"]["customHeaders"],
            );
        } else {
            assert_eq!(code(&response), "custom_header_size_invalid");
        }
    }
}

#[tokio::test]
async fn simulator_bucket_deletion_discards_notification_state() {
    let sim = Simulator::new();
    let bucket = sim.seed("notification-delete");
    let mut rule = notification_rule("original", "original/");
    rule["targetConfiguration"]["hmacSha256SigningSecret"] =
        json!("0123456789abcdef0123456789abcdef");
    let set = api(
        &sim,
        "b2_set_bucket_notification_rules",
        json!({"bucketId":bucket,"eventNotificationRules":[rule]}),
    )
    .await;
    assert_eq!(set.status(), 200);
    let deleted = api(
        &sim,
        "b2_delete_bucket",
        json!({"accountId":ACCOUNT_ID,"bucketId":bucket}),
    )
    .await;
    assert_eq!(deleted.status(), 200);
    assert!(!sim.lock().notification_rules.contains_key(bucket.as_str()));
    let read = raw(
        &sim,
        "GET",
        &format!("/b2api/v4/b2_get_bucket_notification_rules?bucketId={bucket}"),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(read.status(), 400);
}

#[tokio::test]
async fn simulator_notification_rejects_ipv6_webhook_addresses() {
    let sim = Simulator::new();
    let bucket = sim.seed("notification-ipv6");
    let mut rule = notification_rule("ipv6", "");
    rule["targetConfiguration"]["url"] = json!("https://[::1]/hook");
    let response = api(
        &sim,
        "b2_set_bucket_notification_rules",
        json!({"bucketId":bucket,"eventNotificationRules":[rule]}),
    )
    .await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "target_url_domain_invalid");
}

#[tokio::test]
async fn simulator_notification_rejects_invalid_event_types_without_mutation() {
    let sim = Simulator::new();
    let bucket = sim.seed("notification-events");
    let mut invalid = notification_rule("invalid", "");
    invalid["eventTypes"] = json!(["b2:not-an-event"]);
    let response = api(
        &sim,
        "b2_set_bucket_notification_rules",
        json!({"bucketId":bucket,"eventNotificationRules":[invalid]}),
    )
    .await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "event_type_invalid");
    let read = raw(
        &sim,
        "GET",
        &format!("/b2api/v4/b2_get_bucket_notification_rules?bucketId={bucket}"),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(json_of(&read)["eventNotificationRules"], json!([]));
}
#[tokio::test]
async fn simulator_retention_enforces_transitions_and_exact_versions() {
    let sim = Simulator::new();
    let bucket = sim.seed("retention-test");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let first = json_of(&upload(&sim, &bucket, "object", b"first").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let second = json_of(&upload(&sim, &bucket, "object", b"second").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let set = api(&sim, "b2_update_file_retention", json!({"fileId":first,"fileName":"object","fileRetention":{"mode":"compliance","retainUntilTimestamp":4102444800000_i64},"bypassGovernance":false})).await;
    assert_eq!(set.status(), 200);
    let shorter = api(&sim, "b2_update_file_retention", json!({"fileId":first,"fileName":"object","fileRetention":{"mode":"compliance","retainUntilTimestamp":4102444700000_i64},"bypassGovernance":true})).await;
    assert_eq!(shorter.status(), 403);
    let wrong = api(&sim, "b2_update_file_retention", json!({"fileId":first,"fileName":"wrong","fileRetention":{"mode":null,"retainUntilTimestamp":null},"bypassGovernance":true})).await;
    assert_ne!(wrong.status(), 200);
    let first_info = api(&sim, "b2_get_file_info", json!({"fileId":first})).await;
    assert_eq!(
        json_of(&first_info)["fileRetention"]["value"]["retainUntilTimestamp"],
        json!(4102444800000_i64)
    );
    let second_info = api(&sim, "b2_get_file_info", json!({"fileId":second})).await;
    assert!(json_of(&second_info)["fileRetention"]["value"].is_null());
    let listed = api(&sim, "b2_list_file_versions", json!({"bucketId":bucket})).await;
    let rows = json_of(&listed);
    let files = rows["files"].as_array().unwrap();
    let original = files.iter().find(|f| f["fileId"] == first).unwrap();
    assert_eq!(
        original["fileRetention"]["value"]["retainUntilTimestamp"],
        json!(4102444800000_i64)
    );
    let extended = api(&sim, "b2_update_file_retention", json!({"fileId":first,"fileName":"object","fileRetention":{"mode":"compliance","retainUntilTimestamp":4102444900000_i64},"bypassGovernance":false})).await;
    assert_eq!(extended.status(), 200);
    let clear = api(&sim, "b2_update_file_retention", json!({"fileId":first,"fileName":"object","fileRetention":{"mode":null,"retainUntilTimestamp":null},"bypassGovernance":true})).await;
    assert_eq!(clear.status(), 403);
    let read = api(&sim, "b2_get_file_info", json!({"fileId":first})).await;
    assert_eq!(
        json_of(&read)["fileRetention"]["value"]["retainUntilTimestamp"],
        json!(4102444900000_i64)
    );
}

#[tokio::test]
async fn simulator_retention_governance_requires_bypass_and_lock_enabled() {
    let sim = Simulator::new();
    let locked = sim.seed("retention-locked");
    let unlocked = sim.seed("retention-unlocked");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(locked.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let id = json_of(&upload(&sim, &locked, "file", b"data").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = json_of(&upload(&sim, &unlocked, "file", b"data").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let retention = json!({"mode":"governance","retainUntilTimestamp":4102444800000_i64});
    let disabled = api(&sim,"b2_update_file_retention",json!({"fileId":other,"fileName":"file","fileRetention":retention,"bypassGovernance":false})).await;
    assert_eq!(disabled.status(), 400);
    let set = api(
        &sim,
        "b2_update_file_retention",
        json!({"fileId":id,"fileName":"file","fileRetention":retention,"bypassGovernance":false}),
    )
    .await;
    assert_eq!(set.status(), 200);
    let clear = json!({"mode":null,"retainUntilTimestamp":null});
    let denied = api(
        &sim,
        "b2_update_file_retention",
        json!({"fileId":id,"fileName":"file","fileRetention":clear,"bypassGovernance":false}),
    )
    .await;
    assert_eq!(denied.status(), 400);
    let read = api(&sim, "b2_get_file_info", json!({"fileId":id})).await;
    assert_eq!(json_of(&read)["fileRetention"]["value"], retention);
    let allowed = api(
        &sim,
        "b2_update_file_retention",
        json!({"fileId":id,"fileName":"file","fileRetention":clear,"bypassGovernance":true}),
    )
    .await;
    assert_eq!(allowed.status(), 200);
    let read = api(&sim, "b2_get_file_info", json!({"fileId":id})).await;
    assert!(json_of(&read)["fileRetention"]["value"].is_null());
    assert_eq!(upload(&sim, &locked, "hidden", b"data").await.status(), 200);
    let hidden = api(
        &sim,
        "b2_hide_file",
        json!({"bucketId":locked,"fileName":"hidden"}),
    )
    .await;
    let hide_id = json_of(&hidden)["fileId"].as_str().unwrap().to_owned();
    let denied = api(&sim,"b2_update_file_retention",json!({"fileId":hide_id,"fileName":"hidden","fileRetention":retention,"bypassGovernance":false})).await;
    assert_eq!(denied.status(), 405);
    assert_eq!(code(&denied), "method_not_allowed");
}

#[tokio::test]
async fn simulator_retention_rejects_past_time_and_requires_bypass_for_mode_conversion() {
    let sim = Simulator::new();
    let bucket = sim.seed("retention-boundaries");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let id = json_of(&upload(&sim, &bucket, "file", b"data").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let past = api(&sim,"b2_update_file_retention",json!({"fileId":id,"fileName":"file","fileRetention":{"mode":"governance","retainUntilTimestamp":1},"bypassGovernance":false})).await;
    assert_eq!(past.status(), 400);
    let first = api(&sim,"b2_update_file_retention",json!({"fileId":id,"fileName":"file","fileRetention":{"mode":"governance","retainUntilTimestamp":4102444800000_i64},"bypassGovernance":false})).await;
    assert_eq!(first.status(), 200);
    let unchanged = api(
        &sim,
        "b2_update_file_retention",
        json!({
            "fileId": id, "fileName": "file", "bypassGovernance": false,
            "fileRetention": {"mode": "governance", "retainUntilTimestamp": 4102444800000_i64}
        }),
    )
    .await;
    assert_eq!(unchanged.status(), StatusCode::OK);
    assert_eq!(
        json_of(&unchanged)["fileRetention"],
        json_of(&first)["fileRetention"]
    );
    let convert = json!({"mode":"compliance","retainUntilTimestamp":4102444900000_i64});
    let denied = api(
        &sim,
        "b2_update_file_retention",
        json!({"fileId":id,"fileName":"file","fileRetention":convert,"bypassGovernance":false}),
    )
    .await;
    assert_eq!(denied.status(), 400);
    let info = api(&sim, "b2_get_file_info", json!({"fileId":id})).await;
    assert_eq!(
        json_of(&info)["fileRetention"]["value"]["mode"],
        "governance"
    );
    let accepted = api(
        &sim,
        "b2_update_file_retention",
        json!({"fileId":id,"fileName":"file","fileRetention":convert,"bypassGovernance":true}),
    )
    .await;
    assert_eq!(accepted.status(), 200);
}

#[tokio::test]
async fn simulator_retention_expired_settings_still_enforce_update_transitions() {
    let sim = Simulator::new();
    let bucket = sim.seed("retention-expired");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let gov = json_of(&upload(&sim, &bucket, "gov", b"g").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let comp = json_of(&upload(&sim, &bucket, "comp", b"c").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    {
        let mut st = sim.lock();
        for file in st.files.get_mut(bucket.as_str()).unwrap() {
            let mode = if file.version.file_id.as_str() == gov {
                "governance"
            } else {
                "compliance"
            };
            file.version.file_retention = Some(Box::new(crate::types::bucket::ReadAuthorized {
                is_client_authorized_to_read: true,
                value: Some(json!({"mode":mode,"retainUntilTimestamp":1})),
            }));
        }
    }
    let clear = api(&sim,"b2_update_file_retention",json!({"fileId":comp,"fileName":"comp","fileRetention":{"mode":null,"retainUntilTimestamp":null},"bypassGovernance":true})).await;
    assert_eq!(clear.status(), 403);
    let conversion = api(&sim,"b2_update_file_retention",json!({"fileId":gov,"fileName":"gov","fileRetention":{"mode":"compliance","retainUntilTimestamp":4102444800000_i64},"bypassGovernance":false})).await;
    assert_eq!(conversion.status(), 400);
    for (id, mode) in [(&gov, "governance"), (&comp, "compliance")] {
        let info = api(&sim, "b2_get_file_info", json!({"fileId":id})).await;
        assert_eq!(json_of(&info)["fileRetention"]["value"]["mode"], mode);
    }
}
#[tokio::test]
async fn simulator_legal_hold_is_per_version_and_independent_of_retention() {
    let sim = Simulator::new();
    let bucket = sim.seed("legal-hold-test");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let first = json_of(&upload(&sim, &bucket, "object", b"first").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let second = json_of(&upload(&sim, &bucket, "object", b"second").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let retained = api(&sim,"b2_update_file_retention",json!({"fileId":first,"fileName":"object","fileRetention":{"mode":"governance","retainUntilTimestamp":4102444800000_i64},"bypassGovernance":false})).await;
    assert_eq!(retained.status(), 200);
    let set = api(
        &sim,
        "b2_update_file_legal_hold",
        json!({"fileId":first,"fileName":"object","legalHold":"on"}),
    )
    .await;
    assert_eq!(set.status(), 200);
    assert_eq!(json_of(&set)["legalHold"], "on");
    let info = api(&sim, "b2_get_file_info", json!({"fileId":first})).await;
    assert_eq!(json_of(&info)["legalHold"]["value"], "on");
    assert_eq!(
        json_of(&info)["fileRetention"]["value"]["mode"],
        "governance"
    );
    let other = api(&sim, "b2_get_file_info", json!({"fileId":second})).await;
    assert!(json_of(&other)["legalHold"]["value"].is_null());
    let listed = api(&sim, "b2_list_file_versions", json!({"bucketId":bucket})).await;
    let versions = json_of(&listed);
    let first_version = versions["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["fileId"] == first)
        .unwrap();
    assert_eq!(first_version["legalHold"]["value"], "on");
    let wrong = api(
        &sim,
        "b2_update_file_legal_hold",
        json!({"fileId":first,"fileName":"wrong","legalHold":"off"}),
    )
    .await;
    assert_ne!(wrong.status(), 200);
    let still_on = api(&sim, "b2_get_file_info", json!({"fileId":first})).await;
    assert_eq!(json_of(&still_on)["legalHold"]["value"], "on");
    let off = api(
        &sim,
        "b2_update_file_legal_hold",
        json!({"fileId":first,"fileName":"object","legalHold":"off"}),
    )
    .await;
    assert_eq!(off.status(), 200);
    let info = api(&sim, "b2_get_file_info", json!({"fileId":first})).await;
    assert_eq!(json_of(&info)["legalHold"]["value"], "off");
    assert_eq!(
        json_of(&info)["fileRetention"]["value"]["mode"],
        "governance"
    );
}

#[tokio::test]
async fn simulator_legal_hold_rejects_invalid_bucket_values_and_hide_markers() {
    let sim = Simulator::new();
    let bucket = sim.seed("legal-disabled");
    let id = json_of(&upload(&sim, &bucket, "file", b"data").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let disabled = api(
        &sim,
        "b2_update_file_legal_hold",
        json!({"fileId":id,"fileName":"file","legalHold":"on"}),
    )
    .await;
    assert_eq!(disabled.status(), 400);
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let invalid = api(
        &sim,
        "b2_update_file_legal_hold",
        json!({"fileId":id,"fileName":"file","legalHold":"future"}),
    )
    .await;
    assert_eq!(invalid.status(), 400);
    let info = api(&sim, "b2_get_file_info", json!({"fileId":id})).await;
    assert!(json_of(&info)["legalHold"]["value"].is_null());
    let hide = api(
        &sim,
        "b2_hide_file",
        json!({"bucketId":bucket,"fileName":"file"}),
    )
    .await;
    assert_eq!(hide.status(), 200);
    let hidden_id = json_of(&hide)["fileId"].as_str().unwrap().to_owned();
    let denied = api(
        &sim,
        "b2_update_file_legal_hold",
        json!({"fileId":hidden_id,"fileName":"file","legalHold":"on"}),
    )
    .await;
    assert_eq!(denied.status(), 405);
    assert_eq!(code(&denied), "method_not_allowed");
}
#[tokio::test]
async fn simulator_delete_enforces_governance_compliance_and_legal_hold() {
    let sim = Simulator::new();
    let bucket = sim.seed("lock-deletion");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let gov = json_of(&upload(&sim, &bucket, "governance", b"g").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let compliance = json_of(&upload(&sim, &bucket, "compliance", b"c").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let held = json_of(&upload(&sim, &bucket, "held", b"h").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    for (id, name, mode) in [
        (&gov, "governance", "governance"),
        (&compliance, "compliance", "compliance"),
        (&held, "held", "governance"),
    ] {
        let response = api(&sim,"b2_update_file_retention",json!({"fileId":id,"fileName":name,"fileRetention":{"mode":mode,"retainUntilTimestamp":4102444800000_i64},"bypassGovernance":false})).await;
        assert_eq!(response.status(), 200);
    }
    let hold = api(
        &sim,
        "b2_update_file_legal_hold",
        json!({"fileId":held,"fileName":"held","legalHold":"on"}),
    )
    .await;
    assert_eq!(hold.status(), 200);
    let denied = api(
        &sim,
        "b2_delete_file_version",
        json!({"fileId":gov,"fileName":"governance"}),
    )
    .await;
    assert_eq!(denied.status(), 401);
    assert_eq!(code(&denied), "access_denied");
    for (id, name) in [(&compliance, "compliance"), (&held, "held")] {
        let denied = api(
            &sim,
            "b2_delete_file_version",
            json!({"fileId":id,"fileName":name,"bypassGovernance":true}),
        )
        .await;
        assert_eq!(denied.status(), 401);
        let error = json_of(&denied);
        assert_eq!(error["status"], 401);
        assert_eq!(error["code"], "access_denied");
        let expected_message = if name == "compliance" {
            "compliance retention prevents deletion"
        } else {
            "legal hold prevents deletion"
        };
        assert_eq!(error["message"], expected_message);
        assert_eq!(
            api(&sim, "b2_get_file_info", json!({"fileId":id}))
                .await
                .status(),
            200
        );
    }
    let off = api(
        &sim,
        "b2_update_file_legal_hold",
        json!({"fileId":held,"fileName":"held","legalHold":"off"}),
    )
    .await;
    assert_eq!(off.status(), 200);
    let held_delete = api(
        &sim,
        "b2_delete_file_version",
        json!({"fileId":held,"fileName":"held","bypassGovernance":true}),
    )
    .await;
    assert_eq!(held_delete.status(), 200);
    let allowed = api(
        &sim,
        "b2_delete_file_version",
        json!({"fileId":gov,"fileName":"governance","bypassGovernance":true}),
    )
    .await;
    assert_eq!(allowed.status(), 200);
    assert_eq!(
        api(&sim, "b2_get_file_info", json!({"fileId":gov}))
            .await
            .status(),
        404
    );
}

#[tokio::test]
async fn simulator_delete_allows_expired_compliance_without_bypass() {
    let sim = Simulator::new();
    let bucket = sim.seed("expired-delete");
    let id = json_of(&upload(&sim, &bucket, "expired", b"data").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    {
        let mut st = sim.lock();
        st.files.get_mut(bucket.as_str()).unwrap()[0]
            .version
            .file_retention = Some(Box::new(crate::types::bucket::ReadAuthorized {
            is_client_authorized_to_read: true,
            value: Some(json!({"mode":"compliance","retainUntilTimestamp":1})),
        }));
    }
    let deleted = api(
        &sim,
        "b2_delete_file_version",
        json!({"fileId":id,"fileName":"expired"}),
    )
    .await;
    assert_eq!(deleted.status(), 200);
}
#[tokio::test]
async fn simulator_upload_applies_explicit_retention_and_hold() {
    let sim = Simulator::new();
    let locked = sim.seed("upload-lock");
    let unlocked = sim.seed("upload-unlocked");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(locked.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let headers = [
        ("x-bz-file-retention-mode", "governance"),
        (
            "x-bz-file-retention-retain-until-timestamp",
            "4102444800000",
        ),
        ("x-bz-file-legal-hold", "on"),
    ];
    for requested in [&headers[..2], &headers[2..], &headers[..]] {
        let denied =
            upload_with(&sim, &unlocked, "no-lock", b"x", &hex_sha1(b"x"), requested).await;
        assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json_of(&denied)["message"], "Object Lock is not enabled");
    }
    assert_eq!(
        download(&sim, "upload-unlocked", "no-lock", "GET", None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let invalid_retention = upload_with(
        &sim,
        &locked,
        "invalid-retention",
        b"x",
        &hex_sha1(b"x"),
        &[
            ("x-bz-file-retention-mode", "governance"),
            ("x-bz-file-retention-retain-until-timestamp", "-1"),
        ],
    )
    .await;
    assert_eq!(invalid_retention.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_of(&invalid_retention)["message"],
        "retention timestamp must be in the future"
    );
    let uploaded = upload_with(&sim, &locked, "locked", b"x", &hex_sha1(b"x"), &headers).await;
    assert_eq!(uploaded.status(), 200);
    let value = json_of(&uploaded);
    assert_eq!(value["fileRetention"]["value"]["mode"], "governance");
    assert_eq!(
        value["fileRetention"]["value"]["retainUntilTimestamp"],
        4102444800000_i64
    );
    assert_eq!(value["legalHold"]["value"], "on");
    let id = value["fileId"].as_str().unwrap();
    let denied = api(
        &sim,
        "b2_delete_file_version",
        json!({"fileId":id,"fileName":"locked","bypassGovernance":true}),
    )
    .await;
    assert_ne!(denied.status(), 200);
    let partial = upload_with(
        &sim,
        &locked,
        "invalid",
        b"x",
        &hex_sha1(b"x"),
        &[("x-bz-file-retention-mode", "governance")],
    )
    .await;
    assert_eq!(partial.status(), 400);
}

#[tokio::test]
async fn simulator_multipart_preserves_start_retention_and_hold() {
    let sim = Simulator::new();
    let bucket = sim.seed("multipart-lock");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let started=api(&sim,"b2_start_large_file",json!({"bucketId":bucket,"fileName":"locked","contentType":"text/plain","fileRetention":{"mode":"governance","retainUntilTimestamp":4102444800000_i64},"legalHold":"on"})).await;
    assert_eq!(started.status(), 200);
    let start = json_of(&started);
    assert_eq!(start["fileRetention"]["value"]["mode"], "governance");
    assert_eq!(start["legalHold"]["value"], "on");
    let id = start["fileId"].as_str().unwrap();
    let first = vec![b'a'; MIN_PART];
    assert_eq!(put_part(&sim, id, "1", &first).await.status(), 200);
    assert_eq!(put_part(&sim, id, "2", b"tail").await.status(), 200);
    let done = api(
        &sim,
        "b2_finish_large_file",
        json!({"fileId":id,"partSha1Array":[hex_sha1(&first),hex_sha1(b"tail")]}),
    )
    .await;
    assert_eq!(done.status(), 200);
    let done = json_of(&done);
    assert_eq!(done["fileRetention"]["value"]["mode"], "governance");
    assert_eq!(done["legalHold"]["value"], "on");
    let denied = api(
        &sim,
        "b2_delete_file_version",
        json!({"fileId":id,"fileName":"locked","bypassGovernance":true}),
    )
    .await;
    assert_ne!(denied.status(), 200);
}

#[tokio::test]
async fn simulator_multipart_and_copy_reject_non_string_legal_hold() {
    let sim = Simulator::new();
    let bucket = sim.seed("invalid-hold-types");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let start = api(
        &sim,
        "b2_start_large_file",
        json!({"bucketId":bucket,"fileName":"invalid","contentType":"text/plain","legalHold":true}),
    )
    .await;
    assert_eq!(start.status(), 400);
    assert!(sim.lock().large.is_empty());
    let source = json_of(&upload(&sim, &bucket, "source", b"data").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let copy=api(&sim,"b2_copy_file",json!({"sourceFileId":source,"destinationBucketId":bucket,"fileName":"invalid-copy","legalHold":true})).await;
    assert_eq!(copy.status(), 400);
    assert_eq!(sim.lock().files.get(bucket.as_str()).unwrap().len(), 1);
}

#[tokio::test]
async fn simulator_copy_applies_explicit_retention_and_legal_hold() {
    let sim = Simulator::new();
    let bucket = sim.seed("copy-lock");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let source = json_of(&upload(&sim, &bucket, "source", b"data").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let copy=api(&sim,"b2_copy_file",json!({"sourceFileId":source,"destinationBucketId":bucket,"fileName":"copy","fileRetention":{"mode":"compliance","retainUntilTimestamp":4102444800000_i64},"legalHold":"on"})).await;
    assert_eq!(copy.status(), 200);
    let value = json_of(&copy);
    assert_eq!(value["fileRetention"]["value"]["mode"], "compliance");
    assert_eq!(value["legalHold"]["value"], "on");
    let id = value["fileId"].as_str().unwrap();
    let denied = api(
        &sim,
        "b2_delete_file_version",
        json!({"fileId":id,"fileName":"copy","bypassGovernance":true}),
    )
    .await;
    assert_eq!(denied.status(), 401);
    assert_eq!(json_of(&denied)["message"], "legal hold prevents deletion");
}

#[tokio::test]
async fn simulator_default_retention_applies_to_new_uploads_and_can_be_overridden() {
    let sim = Simulator::new();
    let bucket = sim.seed("default-retention");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        let lock = st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap();
        lock["isFileLockEnabled"] = json!(true);
        lock["defaultRetention"] =
            json!({"mode":"governance","period":{"unit":"days","duration":1}});
    }
    let uploaded = upload(&sim, &bucket, "default", b"data").await;
    assert_eq!(uploaded.status(), 200);
    let value = json_of(&uploaded);
    assert_eq!(value["fileRetention"]["value"]["mode"], "governance");
    let time = value["uploadTimestamp"].as_i64().unwrap();
    assert_eq!(
        value["fileRetention"]["value"]["retainUntilTimestamp"],
        time + 86_400_000
    );
    let id = value["fileId"].as_str().unwrap();
    let denied = api(
        &sim,
        "b2_delete_file_version",
        json!({"fileId":id,"fileName":"default"}),
    )
    .await;
    assert_eq!(denied.status(), 401);
    let explicit = [
        ("x-bz-file-retention-mode", "compliance"),
        (
            "x-bz-file-retention-retain-until-timestamp",
            "4102444800000",
        ),
    ];
    let uploaded = upload_with(
        &sim,
        &bucket,
        "override",
        b"data",
        &hex_sha1(b"data"),
        &explicit,
    )
    .await;
    assert_eq!(uploaded.status(), 200);
    assert_eq!(
        json_of(&uploaded)["fileRetention"]["value"]["mode"],
        "compliance"
    );
    let copy = api(
        &sim,
        "b2_copy_file",
        json!({"sourceFileId":id,"destinationBucketId":bucket,"fileName":"copied"}),
    )
    .await;
    assert_eq!(copy.status(), 200);
    let copy = json_of(&copy);
    assert_eq!(copy["fileRetention"]["value"]["mode"], "governance");
    assert_eq!(
        copy["fileRetention"]["value"]["retainUntilTimestamp"],
        copy["uploadTimestamp"].as_i64().unwrap() + 86_400_000
    );
}

#[tokio::test]
async fn simulator_default_retention_is_preserved_through_multipart_finish() {
    let sim = Simulator::new();
    let bucket = sim.seed("multipart-default");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        let lock = st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap();
        lock["isFileLockEnabled"] = json!(true);
        lock["defaultRetention"] =
            json!({"mode":"compliance","period":{"unit":"years","duration":1}});
    }
    let start = api(
        &sim,
        "b2_start_large_file",
        json!({"bucketId":bucket,"fileName":"large","contentType":"text/plain"}),
    )
    .await;
    assert_eq!(start.status(), 200);
    let start = json_of(&start);
    assert_eq!(start["fileRetention"]["value"]["mode"], "compliance");
    assert_eq!(
        start["fileRetention"]["value"]["retainUntilTimestamp"],
        start["uploadTimestamp"].as_i64().unwrap() + 365 * 86_400_000_i64
    );
    let id = start["fileId"].as_str().unwrap();
    let first = vec![b'a'; MIN_PART];
    assert_eq!(put_part(&sim, id, "1", &first).await.status(), 200);
    assert_eq!(put_part(&sim, id, "2", b"tail").await.status(), 200);
    let finish = api(
        &sim,
        "b2_finish_large_file",
        json!({"fileId":id,"partSha1Array":[hex_sha1(&first),hex_sha1(b"tail")]}),
    )
    .await;
    assert_eq!(finish.status(), 200);
    assert_eq!(json_of(&finish)["fileRetention"], start["fileRetention"]);
    assert_eq!(
        json_of(&finish)["uploadTimestamp"],
        start["uploadTimestamp"]
    );
}

#[test]
fn custom_upload_timestamp_accepts_current_but_rejects_future_time() {
    let now = B2TimestampMillis(100);
    assert_eq!(custom_upload_timestamp(Some("100"), now).unwrap(), now);
    let rejected = custom_upload_timestamp(Some("101"), now).unwrap_err();
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code(&rejected), "custom_timestamp_invalid");
}

#[test]
fn retention_timestamp_expires_at_its_exact_deadline() {
    let now = 100;
    assert!(!retention_is_active(99, now));
    assert!(!retention_is_active(100, now));
    assert!(retention_is_active(101, now));
}

#[tokio::test]
async fn simulator_upload_buffer_accepts_the_limit_and_rejects_the_next_byte() {
    const LIMIT: usize = 5;
    let chunks = [Bytes::from_static(b"ab"), Bytes::from_static(b"cde")];
    let body = Box::pin(futures_util::stream::iter(chunks.clone().map(Ok)));
    assert_eq!(
        buffer_simulated_upload(body, LIMIT).await.unwrap(),
        Bytes::from_static(b"abcde")
    );

    let body = Box::pin(futures_util::stream::iter([
        Ok(chunks[0].clone()),
        Ok(chunks[1].clone()),
        Ok(Bytes::from_static(b"f")),
    ]));
    let error = buffer_simulated_upload(body, LIMIT).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("simulator upload exceeds memory limit")
    );
}

#[tokio::test]
async fn simulator_default_retention_uses_custom_upload_timestamp() {
    let sim = Simulator::new();
    let bucket = sim.seed("custom-timestamp");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        let lock = st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap();
        lock["isFileLockEnabled"] = json!(true);
        lock["defaultRetention"] =
            json!({"mode":"governance","period":{"unit":"days","duration":7}});
    }
    let uploaded = upload_with(
        &sim,
        &bucket,
        "single",
        b"data",
        &hex_sha1(b"data"),
        &[("x-bz-custom-upload-timestamp", "1700000000000")],
    )
    .await;
    assert_eq!(uploaded.status(), 200);
    let value = json_of(&uploaded);
    assert_eq!(value["uploadTimestamp"], 1_700_000_000_000_i64);
    assert_eq!(
        value["fileRetention"]["value"]["retainUntilTimestamp"],
        1_700_000_000_000_i64 + 7 * 86_400_000_i64
    );
    let started=api(&sim,"b2_start_large_file",json!({"bucketId":bucket,"fileName":"large","contentType":"text/plain","customUploadTimestamp":"1700000000000"})).await;
    assert_eq!(started.status(), 200);
    let value = json_of(&started);
    assert_eq!(value["uploadTimestamp"], 1_700_000_000_000_i64);
    assert_eq!(
        value["fileRetention"]["value"]["retainUntilTimestamp"],
        1_700_000_000_000_i64 + 7 * 86_400_000_i64
    );
    let future = upload_with(
        &sim,
        &bucket,
        "invalid",
        b"data",
        &hex_sha1(b"data"),
        &[("x-bz-custom-upload-timestamp", "4102444800000")],
    )
    .await;
    assert_eq!(future.status(), 400);
}

#[tokio::test]
async fn simulator_upload_rejects_non_ascii_lock_header() {
    let sim = Simulator::new();
    let bucket = sim.seed("invalid-header");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let response = upload_with(
        &sim,
        &bucket,
        "invalid",
        b"data",
        &hex_sha1(b"data"),
        &[("x-bz-file-legal-hold", "é")],
    )
    .await;
    assert_eq!(response.status(), 400);
    assert!(!sim.lock().files.contains_key(bucket.as_str()));
}
#[tokio::test]
async fn simulator_unfinished_listing_filters_paginates_and_removes_cancelled() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-list");
    let other = sim.seed("resume-other");
    let first = start_large(&sim, &bucket, "docs/one").await;
    let second = start_large(&sim, &bucket, "docs/two").await;
    let _other = start_large(&sim, &other, "docs/other").await;
    let third = start_large(&sim, &bucket, "elsewhere").await;
    let page = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket,"namePrefix":"docs/","maxFileCount":1}),
    )
    .await;
    assert_eq!(page.status(), 200);
    let value = json_of(&page);
    assert_eq!(value["files"].as_array().unwrap().len(), 1);
    assert_eq!(value["files"][0]["fileId"], first);
    assert_eq!(value["nextFileId"], second);
    let page = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket,"namePrefix":"docs/","maxFileCount":1,"startFileId":second}),
    )
    .await;
    assert_eq!(json_of(&page)["files"][0]["fileId"], second);
    assert!(json_of(&page)["nextFileId"].is_null());
    assert_eq!(
        api(&sim, "b2_cancel_large_file", json!({"fileId":second}))
            .await
            .status(),
        200
    );
    let all = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket}),
    )
    .await;
    let body = json_of(&all);
    let ids: Vec<_> = body["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["fileId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![first.as_str(), third.as_str()]);
}

#[tokio::test]
async fn simulator_unfinished_cursor_must_have_been_issued_for_bucket() {
    let sim = Simulator::new();
    let bucket = sim.seed("cursor-bucket");
    let other_bucket = sim.seed("cursor-other");
    let first = start_large(&sim, &bucket, "first").await;
    let cancelled = start_large(&sim, &bucket, "cancelled").await;
    let last = start_large(&sim, &bucket, "last").await;
    let other = start_large(&sim, &other_bucket, "other").await;
    let invented = format!("4_z{}_f{:016x}", bucket, 0x12345678_u64);
    for cursor in [invented.as_str(), other.as_str()] {
        let result = api(
            &sim,
            "b2_list_unfinished_large_files",
            json!({"bucketId":bucket,"startFileId":cursor}),
        )
        .await;
        assert_eq!(
            result.status(),
            400,
            "unissued cursor {cursor} must be rejected"
        );
        assert_eq!(code(&result), "bad_request");
    }
    assert_eq!(
        api(&sim, "b2_cancel_large_file", json!({"fileId":cancelled}))
            .await
            .status(),
        200
    );
    let page = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket,"startFileId":cancelled}),
    )
    .await;
    assert_eq!(page.status(), 200);
    assert_eq!(json_of(&page)["files"][0]["fileId"], last);
    let all = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket}),
    )
    .await;
    let ids: Vec<_> = json_of(&all)["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["fileId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, vec![first, last]);
}

#[tokio::test]
async fn simulator_parts_listing_paginates_and_tracks_replacements() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-parts");
    let id = start_large(&sim, &bucket, "object").await;
    assert_eq!(put_part(&sim, &id, "3", b"old").await.status(), 200);
    assert_eq!(put_part(&sim, &id, "1", b"one").await.status(), 200);
    assert_eq!(put_part(&sim, &id, "3", b"replacement").await.status(), 200);
    let page = api(&sim, "b2_list_parts", json!({"fileId":id,"maxPartCount":1})).await;
    assert_eq!(page.status(), 200);
    let body = json_of(&page);
    assert_eq!(body["parts"][0]["partNumber"], 1);
    assert_eq!(body["parts"][0]["contentSha1"], hex_sha1(b"one"));
    assert_eq!(body["nextPartNumber"], 3);
    let page = api(
        &sim,
        "b2_list_parts",
        json!({"fileId":id,"startPartNumber":3,"maxPartCount":1}),
    )
    .await;
    let body = json_of(&page);
    assert_eq!(body["parts"][0]["partNumber"], 3);
    assert_eq!(body["parts"][0]["contentLength"], 11);
    assert_eq!(body["parts"][0]["contentSha1"], hex_sha1(b"replacement"));
    assert!(body["nextPartNumber"].is_null());
    let invalid = api(
        &sim,
        "b2_list_parts",
        json!({"fileId":id,"startPartNumber":0}),
    )
    .await;
    assert_eq!(invalid.status(), 400);
    let all = api(&sim, "b2_list_parts", json!({"fileId":id})).await;
    assert_eq!(json_of(&all)["parts"].as_array().unwrap().len(), 2);
    assert_eq!(
        api(&sim, "b2_cancel_large_file", json!({"fileId":id}))
            .await
            .status(),
        200
    );
    assert_eq!(
        api(&sim, "b2_list_parts", json!({"fileId":id}))
            .await
            .status(),
        400
    );
}

#[tokio::test]
async fn simulator_unfinished_metadata_is_listed_but_file_info_returns_not_found() {
    let sim = Simulator::new();
    let bucket = sim.seed("unfinished-info");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let start=api(&sim,"b2_start_large_file",json!({"bucketId":bucket,"fileName":"object","contentType":"text/plain","fileInfo":{"example":"value"},"fileRetention":{"mode":"governance","retainUntilTimestamp":4102444800000_i64},"legalHold":"on"})).await;
    assert_eq!(start.status(), 200);
    let id = json_of(&start)["fileId"].as_str().unwrap().to_owned();
    let info = api(&sim, "b2_get_file_info", json!({"fileId":id})).await;
    assert_eq!(info.status(), 404);
    assert_eq!(code(&info), "not_found");
    let listed = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket,"namePrefix":"object"}),
    )
    .await;
    assert_eq!(listed.status(), 200);
    let page = json_of(&listed);
    let rows = page["files"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let value = &rows[0];
    assert_eq!(value["fileId"], id);
    assert_eq!(value["action"], "start");
    assert_eq!(value["contentType"], "text/plain");
    assert_eq!(value["fileInfo"]["example"], "value");
    assert_eq!(value["serverSideEncryption"]["mode"], "none");
    assert_eq!(value["fileRetention"]["value"]["mode"], "governance");
    assert_eq!(value["legalHold"]["value"], "on");
    assert_eq!(
        api(&sim, "b2_cancel_large_file", json!({"fileId":id}))
            .await
            .status(),
        200
    );
    assert_eq!(
        api(&sim, "b2_get_file_info", json!({"fileId":id}))
            .await
            .status(),
        404
    );
}

#[tokio::test]
async fn simulator_resume_listing_endpoints_accept_get_queries() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-get");
    let id = start_large(&sim, &bucket, "file").await;
    assert_eq!(put_part(&sim, &id, "1", b"one").await.status(), 200);
    let files = raw(
        &sim,
        "GET",
        &format!("/b2api/v4/b2_list_unfinished_large_files?bucketId={bucket}&maxFileCount=1"),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(files.status(), 200);
    assert_eq!(json_of(&files)["files"][0]["fileId"], id);
    let parts = raw(
        &sim,
        "GET",
        &format!("/b2api/v4/b2_list_parts?fileId={id}&startPartNumber=1&maxPartCount=1"),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(parts.status(), 200);
    assert_eq!(json_of(&parts)["parts"][0]["partNumber"], 1);
}

#[tokio::test]
async fn simulator_resume_pagination_caps_and_cancelled_cursor_are_stable() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-boundaries");
    let mut ids = Vec::new();
    for index in 0..101 {
        ids.push(start_large(&sim, &bucket, &format!("same-{index:03}")).await);
    }
    let first = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket}),
    )
    .await;
    assert_eq!(first.status(), 200);
    let value = json_of(&first);
    assert_eq!(value["files"].as_array().unwrap().len(), 100);
    assert_eq!(value["nextFileId"], ids[100]);
    assert_eq!(
        api(&sim, "b2_cancel_large_file", json!({"fileId":ids[100]}))
            .await
            .status(),
        200
    );
    let next = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket,"startFileId":ids[100]}),
    )
    .await;
    assert_eq!(next.status(), 200);
    assert!(json_of(&next)["files"].as_array().unwrap().is_empty());
    let invalid = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket,"startFileId":"invalid"}),
    )
    .await;
    assert_eq!(invalid.status(), 400);
    let invalid = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket,"maxFileCount":101}),
    )
    .await;
    assert_eq!(invalid.status(), 400);
    assert_eq!(sim.lock().large.len(), 100);
}

#[tokio::test]
async fn simulator_part_listing_paginates_at_one_thousand() {
    let sim = Simulator::new();
    let bucket = sim.seed("parts-boundaries");
    let id = start_large(&sim, &bucket, "many").await;
    for index in 1..=1001 {
        assert_eq!(
            put_part(&sim, &id, &index.to_string(), b"x").await.status(),
            200
        );
    }
    let first = api(
        &sim,
        "b2_list_parts",
        json!({"fileId":id,"maxPartCount":1000}),
    )
    .await;
    let value = json_of(&first);
    assert_eq!(value["parts"].as_array().unwrap().len(), 1000);
    assert_eq!(value["nextPartNumber"], 1001);
    let last = api(
        &sim,
        "b2_list_parts",
        json!({"fileId":id,"startPartNumber":1001,"maxPartCount":1000}),
    )
    .await;
    assert_eq!(json_of(&last)["parts"][0]["partNumber"], 1001);
    assert!(json_of(&last)["nextPartNumber"].is_null());
    let invalid = api(
        &sim,
        "b2_list_parts",
        json!({"fileId":id,"maxPartCount":1001}),
    )
    .await;
    assert_eq!(invalid.status(), 400);
    assert_eq!(sim.lock().large.get(&id).unwrap().parts.len(), 1001);
}

#[tokio::test]
async fn simulator_finish_removes_unfinished_listing_and_parts() {
    let sim = Simulator::new();
    let bucket = sim.seed("finish-listing");
    let id = start_large(&sim, &bucket, "complete").await;
    let first = vec![b'x'; MIN_PART];
    assert_eq!(put_part(&sim, &id, "1", &first).await.status(), 200);
    assert_eq!(put_part(&sim, &id, "2", b"tail").await.status(), 200);
    let done = api(
        &sim,
        "b2_finish_large_file",
        json!({"fileId":id,"partSha1Array":[hex_sha1(&first),hex_sha1(b"tail")]}),
    )
    .await;
    assert_eq!(done.status(), 200);
    let listing = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket}),
    )
    .await;
    assert!(json_of(&listing)["files"].as_array().unwrap().is_empty());
    assert_eq!(
        api(&sim, "b2_list_parts", json!({"fileId":id}))
            .await
            .status(),
        400
    );
    let info = api(&sim, "b2_get_file_info", json!({"fileId":id})).await;
    assert_eq!(json_of(&info)["action"], "upload");
}

#[tokio::test]
async fn simulator_part_listing_reports_encryption_metadata() {
    let sim = Simulator::new();
    let bucket = sim.seed("parts-encryption");
    let start=api(&sim,"b2_start_large_file",json!({"bucketId":bucket,"fileName":"secure","contentType":"text/plain","serverSideEncryption":{"mode":"SSE-B2","algorithm":"AES256"}})).await;
    assert_eq!(start.status(), 200);
    let id = json_of(&start)["fileId"].as_str().unwrap().to_owned();
    let uploaded = put_part(&sim, &id, "1", b"one").await;
    assert_eq!(uploaded.status(), 200);
    let listed = api(&sim, "b2_list_parts", json!({"fileId":id})).await;
    assert_eq!(listed.status(), 200);
    assert_eq!(
        json_of(&listed)["parts"][0]["serverSideEncryption"]["mode"],
        "SSE-B2"
    );
    assert_eq!(
        json_of(&listed)["parts"][0]["serverSideEncryption"]["algorithm"],
        "AES256"
    );
    assert_eq!(
        json_of(&listed)["parts"][0]["uploadTimestamp"],
        json_of(&uploaded)["uploadTimestamp"]
    );
}

// Recorded live responses: docs/product-specs/live-verification.md, Hide backfill.
#[tokio::test]
async fn live_repeat_hide_is_rejected() {
    let sim = Simulator::new();
    let bucket = sim.seed("repeat-hide");
    assert_eq!(upload(&sim, &bucket, "name", b"one").await.status(), 200);
    assert_eq!(
        api(
            &sim,
            "b2_hide_file",
            json!({"bucketId":bucket,"fileName":"name"})
        )
        .await
        .status(),
        200
    );
    let again = api(
        &sim,
        "b2_hide_file",
        json!({"bucketId":bucket,"fileName":"name"}),
    )
    .await;
    assert_eq!(again.status(), 400);
    assert_eq!(code(&again), "already_hidden");
    let versions = api(&sim, "b2_list_file_versions", json!({"bucketId":bucket})).await;
    assert_eq!(json_of(&versions)["files"].as_array().unwrap().len(), 2);
    assert_eq!(upload(&sim, &bucket, "name", b"new").await.status(), 200);
    assert_eq!(
        api(
            &sim,
            "b2_hide_file",
            json!({"bucketId":bucket,"fileName":"name"})
        )
        .await
        .status(),
        200
    );
}

// Recorded live responses: docs/product-specs/live-verification.md, Object Lock and notifications.
#[tokio::test]
async fn live_compliance_shortening_is_forbidden() {
    let sim = Simulator::new();
    let bucket = sim.seed("shorten");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let id = json_of(&upload(&sim, &bucket, "name", b"one").await)["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let req = |until| json!({"fileId":id,"fileName":"name","fileRetention":{"mode":"compliance","retainUntilTimestamp":until},"bypassGovernance":true});
    assert_eq!(
        api(&sim, "b2_update_file_retention", req(4102444800000_i64))
            .await
            .status(),
        200
    );
    let denied = api(&sim, "b2_update_file_retention", req(4102444700000_i64)).await;
    assert_eq!(denied.status(), 403);
    assert_eq!(code(&denied), "access_denied");
}

// Recorded live responses: docs/product-specs/live-verification.md, Object Lock and notifications.
#[tokio::test]
async fn live_protected_deletion_is_access_denied() {
    let sim = Simulator::new();
    let bucket = sim.seed("protected-delete");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    for name in ["compliance", "held"] {
        let id = json_of(&upload(&sim, &bucket, name, b"one").await)["fileId"]
            .as_str()
            .unwrap()
            .to_owned();
        let (op, body) = if name == "held" {
            (
                "b2_update_file_legal_hold",
                json!({"fileId":id,"fileName":name,"legalHold":"on"}),
            )
        } else {
            (
                "b2_update_file_retention",
                json!({"fileId":id,"fileName":name,"fileRetention":{"mode":"compliance","retainUntilTimestamp":4102444800000_i64}}),
            )
        };
        assert_eq!(api(&sim, op, body).await.status(), 200);
        let denied = api(
            &sim,
            "b2_delete_file_version",
            json!({"fileId":id,"fileName":name,"bypassGovernance":true}),
        )
        .await;
        assert_eq!(denied.status(), 401, "{name}");
        assert_eq!(code(&denied), "access_denied");
        #[cfg(feature = "unstable-data-plane")]
        {
            let error = crate::Error::from_api_response(&denied).mark_delete_refusal();
            assert!(error.is_lock_refusal());
            assert_eq!(error.status(), Some(401));
            assert_eq!(error.b2_code(), Some("access_denied"));
        }
    }
}

// Recorded live responses: docs/product-specs/live-verification.md, keys-crud.
#[tokio::test]
async fn live_revoked_and_unknown_key_deletion() {
    let sim = Simulator::new();
    let created = api(
        &sim,
        "b2_create_key",
        json!({"accountId":ACCOUNT_ID,"keyName":"revoked","capabilities":[]}),
    )
    .await;
    assert_eq!(created.status(), 200);
    let id = json_of(&created)["applicationKeyId"]
        .as_str()
        .unwrap()
        .to_owned();
    let deleted = api(&sim, "b2_delete_key", json!({"applicationKeyId":id})).await;
    assert_eq!(deleted.status(), 200);
    let repeated = api(&sim, "b2_delete_key", json!({"applicationKeyId":id})).await;
    assert_eq!(repeated.status(), 200);
    assert_eq!(json_of(&repeated), json_of(&deleted));
    let unknown = api(
        &sim,
        "b2_delete_key",
        json!({"applicationKeyId":"never-issued"}),
    )
    .await;
    assert_eq!(unknown.status(), 400);
    assert_eq!(code(&unknown), "bad_request");
}

#[tokio::test]
async fn live_never_issued_key_deletion_is_bad_request() {
    let sim = Simulator::new();
    let response = api(
        &sim,
        "b2_delete_key",
        json!({"applicationKeyId":"never-issued"}),
    )
    .await;
    assert_eq!(response.status(), 400);
    assert_eq!(code(&response), "bad_request");
    assert!(crate::Error::from_api_response(&response).is_not_found());
}

#[tokio::test]
async fn rejected_key_requests_leave_the_key_list_empty() {
    let sim = Simulator::new();
    let bucket = sim.seed("invalid-key-scope");
    for (field, value, message) in [
        (
            "accountId",
            json!("other-account"),
            "accountId does not match the simulator account",
        ),
        ("keyName", json!("invalid name"), "invalid keyName"),
        (
            "capabilities",
            json!([1]),
            "capabilities must contain strings",
        ),
        (
            "bucketId",
            json!(bucket),
            "bucketId and bucketIds cannot both be set",
        ),
        ("namePrefix", json!(42), "namePrefix must be a string"),
    ] {
        let mut body = json!({
            "accountId": ACCOUNT_ID, "keyName": "valid",
            "capabilities": ["listFiles"], "bucketIds": [bucket],
        });
        body[field] = value;
        let response = api(&sim, "b2_create_key", body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json_of(&response)["message"], message);
    }
    let response = api(&sim, "b2_list_keys", json!({"accountId": ACCOUNT_ID})).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_of(&response)["keys"], json!([]));
}

#[tokio::test]
async fn simulator_copy_inherits_source_bucket_and_rejects_bad_replacements() {
    let sim = Simulator::new();
    let bucket = sim.seed("copy-destination-default");
    let uploaded = upload_with(
        &sim,
        &bucket,
        "source",
        b"abc",
        &hex_sha1(b"abc"),
        &[("x-bz-info-source", "fixture")],
    )
    .await;
    assert_eq!(uploaded.status(), StatusCode::OK);
    let source = json_of(&uploaded)["fileId"].clone();
    let base = json!({"sourceFileId": source, "fileName": "destination"});
    let mut valid = base.clone();
    valid["metadataDirective"] = json!("REPLACE");
    valid["contentType"] = json!("application/octet-stream");
    valid["destinationServerSideEncryption"] = json!({"mode":"SSE-B2","algorithm":"AES256"});
    let response = api(&sim, "b2_copy_file", valid).await;
    assert_eq!(response.status(), StatusCode::OK);
    let copy = json_of(&response);
    assert_eq!(copy["bucketId"], json!(bucket));
    assert_eq!(copy["fileInfo"], json!({}));
    assert_eq!(copy["contentType"], "application/octet-stream");
    assert_eq!(copy["serverSideEncryption"]["mode"], "SSE-B2");
    assert_eq!(
        download(&sim, "copy-destination-default", "destination", "GET", None)
            .await
            .body(),
        &Bytes::from_static(b"abc")
    );

    let mut excessive = serde_json::Map::new();
    for n in 0..11 {
        excessive.insert(format!("tag{n}"), json!("value"));
    }
    for (patch, message) in [
        (json!({"fileName": ""}), "invalid fileName"),
        (json!({"fileName": "x".repeat(1025)}), "invalid fileName"),
        (
            json!({"fileName": "", "metadataDirective": "unknown"}),
            "invalid fileName",
        ),
        (
            json!({"contentType": "text/plain"}),
            "invalid metadata directive",
        ),
        (json!({"fileInfo": {}}), "invalid metadata directive"),
        (
            json!({"metadataDirective": "unknown"}),
            "invalid metadata directive",
        ),
        (
            json!({"metadataDirective": "REPLACE", "contentType": ""}),
            "contentType must not be empty",
        ),
        (
            json!({"metadataDirective": "REPLACE", "contentType": "text/plain", "fileInfo": {"": "value"}}),
            "empty file information name",
        ),
        (
            json!({"metadataDirective": "REPLACE", "contentType": "text/plain", "fileInfo": excessive}),
            "too many file information entries",
        ),
        (
            json!({"sourceServerSideEncryption": {"mode": "unknown", "algorithm": "AES256"}}),
            "invalid source encryption mode",
        ),
    ] {
        let mut request = base.clone();
        request
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let response = api(&sim, "b2_copy_file", request).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{response:?}");
        assert_eq!(json_of(&response)["message"], message);
    }
    let response = api(&sim, "b2_list_file_versions", json!({"bucketId":bucket})).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_of(&response)["files"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn simulator_hide_accepts_the_maximum_name_length() {
    let sim = Simulator::new();
    let bucket = sim.seed("hide-name-limit");
    let name = "x".repeat(1024);
    assert_eq!(
        upload(&sim, &bucket, &name, b"payload").await.status(),
        StatusCode::OK
    );
    let response = api(
        &sim,
        "b2_hide_file",
        json!({"bucketId":bucket, "fileName":name}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_of(&response)["fileName"], name);
    assert_eq!(
        download(&sim, "hide-name-limit", &name, "GET", None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn simulator_copy_accepts_exact_name_and_metadata_limits() {
    let sim = Simulator::new();
    let created = api(
        &sim,
        "b2_create_bucket",
        json!({"accountId":ACCOUNT_ID, "bucketName":"copy-metadata-limits",
            "bucketType":"allPrivate", "fileLockEnabled":true}),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let bucket = BucketId::new(json_of(&created)["bucketId"].as_str().unwrap()).unwrap();
    let uploaded = upload(&sim, &bucket, "source", b"payload").await;
    assert_eq!(uploaded.status(), StatusCode::OK);
    let source = json_of(&uploaded)["fileId"].clone();
    let name = "x".repeat(1024);
    let response = api(
        &sim,
        "b2_copy_file",
        json!({
            "sourceFileId":source, "fileName":name, "metadataDirective":"REPLACE",
            "contentType":"text/plain", "fileInfo":(0..10)
                .map(|index| (format!("tag{index}"), "value"))
                .collect::<BTreeMap<_,_>>(),
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_of(&response)["fileName"], name);
    assert_eq!(
        json_of(&response)["fileInfo"].as_object().unwrap().len(),
        10
    );
    assert_eq!(
        download(&sim, "copy-metadata-limits", &name, "GET", None)
            .await
            .body(),
        &Bytes::from_static(b"payload")
    );

    // "copy" plus "tag" costs 31 header bytes, plus 8 framing bytes for plaintext.
    // The space in the value contributes three percent-encoded bytes.
    for (setting, available) in [
        (None, 6958),
        (
            Some((
                "destinationServerSideEncryption",
                json!({"mode":"SSE-B2","algorithm":"AES256"}),
            )),
            2014,
        ),
        (Some(("legalHold", json!("on"))), 2014),
    ] {
        for (length, status) in [
            (available, StatusCode::OK),
            (available + 1, StatusCode::BAD_REQUEST),
        ] {
            let value = format!("{} ", "x".repeat(length));
            let mut request = json!({
                "sourceFileId":source, "fileName":"copy", "metadataDirective":"REPLACE",
                "contentType":"text/plain", "fileInfo":{"tag":value},
            });
            if let Some((field, value)) = &setting {
                request[*field] = value.clone();
            }
            let response = api(&sim, "b2_copy_file", request).await;
            assert_eq!(
                response.status(),
                status,
                "setting={setting:?}, length={length}"
            );
            if status == StatusCode::OK {
                assert_eq!(json_of(&response)["fileInfo"]["tag"], value);
            } else {
                assert_eq!(json_of(&response)["message"], "file information too large");
            }
        }
    }
}

#[tokio::test]
async fn simulator_rejects_invalid_webhook_settings_without_replacing_rules() {
    let sim = Simulator::new();
    let bucket = sim.seed("webhook-wire-validation");
    let existing = notification_rule("existing", "existing/");
    let response = api(
        &sim,
        "b2_set_bucket_notification_rules",
        json!({"bucketId":bucket,"eventNotificationRules":[existing]}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    for (field, value, detail) in [
        ("url", json!(3), "target_url_invalid"),
        (
            "url",
            json!("https://backblaze.com/hook"),
            "target_url_domain_invalid",
        ),
        (
            "url",
            json!("https://docs.backblaze.com/hook"),
            "target_url_domain_invalid",
        ),
        (
            "url",
            json!("https://backblazeb2.com/hook"),
            "target_url_domain_invalid",
        ),
        (
            "url",
            json!("https://s3.backblazeb2.com/hook"),
            "target_url_domain_invalid",
        ),
        (
            "hmacSha256SigningSecret",
            json!("a".repeat(31)),
            "signing_secret_invalid",
        ),
        (
            "hmacSha256SigningSecret",
            json!(format!("{}!", "a".repeat(31))),
            "signing_secret_invalid",
        ),
        (
            "url",
            json!("https://invalid domain/hook"),
            "target_url_invalid",
        ),
        (
            "hmacSha256SigningSecret",
            json!(7),
            "signing_secret_invalid",
        ),
        ("customHeaders", json!({}), "invalid customHeaders"),
        (
            "customHeaders",
            json!([{"name":"","value":"value"}]),
            "custom_header_name_empty",
        ),
        (
            "customHeaders",
            json!([{"name":"X-Key"}]),
            "custom_header_value_invalid",
        ),
        (
            "customHeaders",
            json!([{"name":"X-Key space","value":"value"}]),
            "custom_header_name_invalid",
        ),
        (
            "customHeaders",
            json!([{"name":"X-Key","value":"newline\n"}]),
            "custom_header_value_invalid",
        ),
        ("targetType", json!("unknown"), "invalid targetType"),
        (
            "url",
            json!("https://user@example.invalid/hook"),
            "target_url_invalid",
        ),
        ("maxEventsPerBatch", json!(51), "invalid maxEventsPerBatch"),
        (
            "customHeaders",
            json!(
                (0..11)
                    .map(|i| json!({"name":format!("X-Key-{i}"),"value":"value"}))
                    .collect::<Vec<_>>()
            ),
            "too_many_custom_headers",
        ),
        (
            "customHeaders",
            json!([{"name":"X-Bz-File-Name","value":"value"}]),
            "custom_header_name_disallowed",
        ),
        (
            "customHeaders",
            json!([{"name":"X-Custom","value":"x".repeat(2049)}]),
            "custom_header_size_invalid",
        ),
    ] {
        let mut rule = notification_rule("updated", "updated/");
        rule["targetConfiguration"][field] = value;
        let response = api(
            &sim,
            "b2_set_bucket_notification_rules",
            json!({"bucketId":bucket,"eventNotificationRules":[rule]}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = json_of(&response);
        assert!(
            body["message"] == detail || body["code"] == detail,
            "{body}"
        );
    }
    for (field, value, detail) in [
        ("eventTypes", json!([]), "event_types_empty"),
        (
            "targetConfiguration",
            json!(null),
            "invalid targetConfiguration",
        ),
    ] {
        let mut rule = notification_rule("updated", "updated/");
        rule[field] = value;
        let response = api(
            &sim,
            "b2_set_bucket_notification_rules",
            json!({"bucketId":bucket,"eventNotificationRules":[rule]}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = json_of(&response);
        assert!(
            body["message"] == detail || body["code"] == detail,
            "{body}"
        );
    }
    let path = format!("/b2api/v4/b2_get_bucket_notification_rules?bucketId={bucket}");
    let wrong_method = raw(
        &sim,
        "POST",
        &path,
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);
    let response = raw(
        &sim,
        "GET",
        &path,
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    let body = json_of(&response);
    assert_eq!(body["eventNotificationRules"].as_array().unwrap().len(), 1);
    assert_eq!(body["eventNotificationRules"][0]["name"], "existing");
}

#[tokio::test]
async fn simulator_multipart_finish_requires_all_parts_to_exist() {
    let sim = Simulator::new();
    let bucket = sim.seed("multipart-gap");
    let id = start_large(&sim, &bucket, "object").await;
    let full = vec![b'x'; MIN_PART];
    assert_eq!(
        put_part(&sim, &id, "1", &full).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        put_part(&sim, &id, "3", b"third").await.status(),
        StatusCode::OK
    );
    for (request, diagnostic) in [
        (json!({"fileId":id}), "missing partSha1Array"),
        (
            json!({"fileId":id,"partSha1Array":[hex_sha1(&full),hex_sha1(b"third")]}),
            "Part 2 is missing",
        ),
    ] {
        let response = api(&sim, "b2_finish_large_file", request).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(code(&response), "bad_request");
        assert_eq!(json_of(&response)["message"], diagnostic);
        let unfinished = api(
            &sim,
            "b2_list_unfinished_large_files",
            json!({"bucketId":bucket}),
        )
        .await;
        assert_eq!(json_of(&unfinished)["files"][0]["fileId"], id);
        let listed = api(&sim, "b2_list_file_names", json!({"bucketId":bucket})).await;
        assert_eq!(json_of(&listed)["files"], json!([]));
    }
}

#[tokio::test]
async fn simulator_download_supports_suffixes_and_rejects_hide_markers_by_id() {
    let sim = Simulator::new();
    let bucket = sim.seed("suffix-and-hide");
    let original = upload(&sim, &bucket, "object", b"abcdef").await;
    let original_id = json_of(&original)["fileId"].clone();
    let range = download(&sim, "suffix-and-hide", "object", "GET", Some("bytes=-2")).await;
    assert_eq!(range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(&range.headers()["content-range"], "bytes 4-5/6");
    assert_eq!(range.body(), &Bytes::from_static(b"ef"));
    for invalid in ["bytes=-0", "bytes=3-2", "bytes=6-"] {
        let response = download(&sim, "suffix-and-hide", "object", "GET", Some(invalid)).await;
        assert_eq!(
            response.status(),
            StatusCode::RANGE_NOT_SATISFIABLE,
            "{invalid}"
        );
        assert_eq!(code(&response), "range_not_satisfiable");
    }
    let hidden = api(
        &sim,
        "b2_hide_file",
        json!({"bucketId":bucket,"fileName":"object"}),
    )
    .await;
    let marker_id = json_of(&hidden)["fileId"].clone();
    let marker = api(&sim, "b2_get_file_info", json!({"fileId":marker_id})).await;
    assert_eq!(json_of(&marker)["action"], "hide");
    let response = raw(
        &sim,
        "GET",
        &format!(
            "/b2api/v4/b2_download_file_by_id?fileId={}",
            marker_id.as_str().unwrap()
        ),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(code(&response), "not_found");
    let rejected = api(
        &sim,
        "b2_delete_file_version",
        json!({"fileId":original_id,"fileName":"another-name"}),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    let original = api(&sim, "b2_get_file_info", json!({"fileId":original_id})).await;
    assert_eq!(json_of(&original)["fileName"], "object");
}

#[tokio::test]
async fn simulator_invalid_upload_headers_leave_no_file_versions() {
    let sim = Simulator::new();
    let bucket = sim.seed("invalid-upload-wire");
    let key = STANDARD.encode([7; 32]);
    let checksum = STANDARD.encode(Md5::digest([7; 32]));
    let expected = hex_sha1(b"abc");
    for (extra, digest, code_expected, message) in [
        (
            vec![("x-bz-custom-upload-timestamp", "not-a-timestamp")],
            expected.as_str(),
            "custom_timestamp_invalid",
            "invalid custom upload timestamp",
        ),
        (
            vec![("x-bz-custom-upload-timestamp", "+0")],
            expected.as_str(),
            "custom_timestamp_invalid",
            "invalid custom upload timestamp",
        ),
        (
            vec![("x-bz-custom-upload-timestamp", "99999999999999999999999")],
            expected.as_str(),
            "custom_timestamp_invalid",
            "invalid custom upload timestamp",
        ),
        (
            vec![("x-bz-server-side-encryption", "unknown")],
            expected.as_str(),
            "bad_request",
            "invalid server-side encryption",
        ),
        (
            vec![("x-bz-server-side-encryption-customer-algorithm", "unknown")],
            expected.as_str(),
            "bad_request",
            "invalid customer encryption algorithm",
        ),
        (
            vec![
                ("x-bz-server-side-encryption-customer-algorithm", "AES256"),
                ("x-bz-server-side-encryption-customer-key", "%%%"),
            ],
            expected.as_str(),
            "bad_request",
            "invalid customer encryption key",
        ),
        (
            vec![
                ("x-bz-server-side-encryption-customer-algorithm", "AES256"),
                ("x-bz-server-side-encryption-customer-key", "AAAA"),
            ],
            expected.as_str(),
            "bad_request",
            "invalid customer encryption key",
        ),
        (
            vec![
                ("x-bz-server-side-encryption-customer-algorithm", "AES256"),
                ("x-bz-server-side-encryption-customer-key", key.as_str()),
                ("x-bz-server-side-encryption-customer-key-md5", "%%%"),
            ],
            expected.as_str(),
            "bad_request",
            "invalid customer encryption checksum",
        ),
        (
            vec![],
            "hex_digits_at_end",
            "bad_request",
            "body too short for trailing SHA-1",
        ),
    ] {
        let response = upload_with(&sim, &bucket, "object", b"abc", digest, &extra).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(code(&response), code_expected);
        assert_eq!(json_of(&response)["message"], message);
    }
    let response = upload_with(
        &sim,
        &bucket,
        "object",
        &[0xff; 43],
        "hex_digits_at_end",
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json_of(&response)["message"], "trailing SHA-1 is not hex");
    let listed = api(&sim, "b2_list_file_versions", json!({"bucketId":bucket})).await;
    assert_eq!(json_of(&listed)["files"], json!([]));

    let upload = upload_with(
        &sim,
        &bucket,
        "valid",
        b"abc",
        &expected,
        &[
            ("x-bz-server-side-encryption-customer-algorithm", "AES256"),
            ("x-bz-server-side-encryption-customer-key", key.as_str()),
            (
                "x-bz-server-side-encryption-customer-key-md5",
                checksum.as_str(),
            ),
        ],
    )
    .await;
    assert_eq!(upload.status(), StatusCode::OK);
    assert_eq!(json_of(&upload)["serverSideEncryption"]["mode"], "SSE-C");
}

#[tokio::test]
async fn simulator_multipart_listing_validates_get_query_and_method() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-wire-validation");
    let id = start_large(&sim, &bucket, "file").await;
    for (method, suffix, status, message) in [
        (
            "GET",
            format!("?fileId={id}&fileId={id}"),
            StatusCode::BAD_REQUEST,
            "duplicate query parameter",
        ),
        (
            "DELETE",
            format!("?fileId={id}"),
            StatusCode::METHOD_NOT_ALLOWED,
            "GET or POST required",
        ),
    ] {
        let response = raw(
            &sim,
            method,
            &format!("/b2api/v4/b2_list_parts{suffix}"),
            &[("authorization", TOKEN)],
            Bytes::new(),
        )
        .await;
        assert_eq!(response.status(), status);
        assert_eq!(json_of(&response)["message"], message);
    }
    for (field, message) in [
        ("namePrefix", "invalid namePrefix"),
        ("startFileId", "invalid startFileId"),
    ] {
        let mut request = json!({"bucketId":bucket});
        request[field] = json!(true);
        let response = api(&sim, "b2_list_unfinished_large_files", request).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json_of(&response)["message"], message);
    }
    let listing = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket}),
    )
    .await;
    assert_eq!(json_of(&listing)["files"][0]["fileId"], id);
}

#[tokio::test]
async fn simulator_bucket_configuration_errors_do_not_apply_updates() {
    let sim = Simulator::new();
    let bucket = sim.seed("bucket-settings");
    let read = || {
        api(
            &sim,
            "b2_list_buckets",
            json!({"accountId":ACCOUNT_ID,"bucketId":bucket}),
        )
    };
    let before = json_of(&read().await);
    for (field, value, message) in [
        (
            "bucketInfo",
            json!([]),
            "bucketInfo must map strings to strings",
        ),
        ("corsRules", json!({}), "corsRules must be an array"),
        (
            "lifecycleRules",
            json!({}),
            "lifecycleRules must be an array",
        ),
        (
            "defaultServerSideEncryption",
            json!({"mode":"SSE-B2","algorithm":42}),
            "invalid default encryption",
        ),
        (
            "defaultServerSideEncryption",
            json!({"mode":"none"}),
            "unsupported default encryption",
        ),
    ] {
        let mut payload = json!({"accountId":ACCOUNT_ID,"bucketId":bucket});
        payload[field] = value;
        let response = api(&sim, "b2_update_bucket", payload).await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{field}: {response:?}"
        );
        assert_eq!(json_of(&response)["message"], message);
        assert_eq!(json_of(&read().await), before);
    }
    let config = json!({"asReplicationDestination":{"sourceToDestinationKeyMapping":{"source-key":"destination-key"}}});
    let updated = api(
        &sim,
        "b2_update_bucket",
        json!({"accountId":ACCOUNT_ID,"bucketId":bucket,"replicationConfiguration":config}),
    )
    .await;
    assert_eq!(updated.status(), StatusCode::OK);
    assert_eq!(
        json_of(&read().await)["buckets"][0]["replicationConfiguration"]["value"],
        config
    );
}

#[tokio::test]
async fn simulator_wrong_account_and_invalid_key_scopes_leave_no_authorizations() {
    let sim = Simulator::new();
    let bucket = sim.seed("scope-validation");
    let payload = json!({"accountId":ACCOUNT_ID,"keyName":"valid","capabilities":["listBuckets"]});
    for (field, value, message) in [
        ("bucketIds", json!([]), "bucketIds must be a nonempty array"),
        ("bucketIds", json!([42]), "invalid bucketId"),
        ("validDurationInSeconds", json!(0), "invalid key duration"),
        (
            "validDurationInSeconds",
            json!(86_400_000),
            "invalid key duration",
        ),
    ] {
        let mut request = payload.clone();
        request[field] = value;
        let result = api(&sim, "b2_create_key", request).await;
        assert_eq!(result.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json_of(&result)["message"], message);
    }
    let listed = api(&sim, "b2_list_keys", json!({"accountId":"unrelated"})).await;
    assert_eq!(listed.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_of(&api(&sim, "b2_list_keys", json!({"accountId":ACCOUNT_ID})).await)["keys"],
        json!([])
    );
    let mut request = payload;
    request["bucketId"] = json!(bucket);
    let response = raw(
        &sim,
        "POST",
        "/b2api/v3/b2_create_key",
        &[("authorization", TOKEN)],
        request.to_string(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let listed = api(
        &sim,
        "b2_list_keys",
        json!({"accountId":ACCOUNT_ID,"maxKeyCount":1}),
    )
    .await;
    assert_eq!(json_of(&listed)["keys"][0]["bucketIds"], json!([bucket]));
    assert!(json_of(&listed)["keys"][0].get("applicationKey").is_none());
}

#[tokio::test]
async fn simulator_copy_installs_destination_key_and_checks_key_modes() {
    let sim = Simulator::new();
    let bucket = sim.seed("copy-destination-key");
    let original = upload(&sim, &bucket, "plain", b"content").await;
    let source = json_of(&original)["fileId"].clone();
    let raw_key = [8u8; 32];
    let key = STANDARD.encode(raw_key);
    let md5 = STANDARD.encode(Md5::digest(raw_key));
    let encryption =
        json!({"mode":"SSE-C","algorithm":"AES256","customerKey":key,"customerKeyMd5":md5});
    let base = json!({"sourceFileId":source,"fileName":"encrypted","destinationBucketId":bucket});
    for (field, value, status, message) in [
        (
            "sourceServerSideEncryption",
            encryption.clone(),
            StatusCode::BAD_REQUEST,
            "source does not use customer encryption",
        ),
        (
            "destinationServerSideEncryption",
            json!({"mode":"unknown"}),
            StatusCode::BAD_REQUEST,
            "invalid destination encryption",
        ),
        (
            "range",
            json!(1),
            StatusCode::BAD_REQUEST,
            "range must be a string",
        ),
    ] {
        let mut payload = base.clone();
        payload[field] = value;
        let response = api(&sim, "b2_copy_file", payload).await;
        assert_eq!(response.status(), status);
        assert_eq!(json_of(&response)["message"], message);
    }
    let mut payload = base;
    payload["destinationServerSideEncryption"] = encryption;
    let output = api(&sim, "b2_copy_file", payload).await;
    assert_eq!(output.status(), StatusCode::OK);
    assert_eq!(json_of(&output)["serverSideEncryption"]["mode"], "SSE-C");
    let denied = download(&sim, "copy-destination-key", "encrypted", "GET", None).await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let read = raw(
        &sim,
        "GET",
        "/file/copy-destination-key/encrypted",
        &[
            ("authorization", TOKEN),
            ("x-bz-server-side-encryption-customer-algorithm", "AES256"),
            ("x-bz-server-side-encryption-customer-key", &key),
            ("x-bz-server-side-encryption-customer-key-md5", &md5),
        ],
        Bytes::new(),
    )
    .await;
    assert_eq!(read.status(), StatusCode::OK);
    assert_eq!(read.body(), &Bytes::from_static(b"content"));
}

#[tokio::test]
async fn malformed_retention_requests_cannot_change_an_existing_version() {
    let sim = Simulator::new();
    let bucket = sim.seed("malformed-retention");
    {
        let mut st = sim.lock();
        let i = st.bucket_by_id(bucket.as_str()).unwrap();
        st.buckets[i]
            .file_lock_configuration
            .as_mut()
            .unwrap()
            .value
            .as_mut()
            .unwrap()["isFileLockEnabled"] = json!(true);
    }
    let response = upload_with(
        &sim,
        &bucket,
        "object",
        b"content",
        &hex_sha1(b"content"),
        &[
            ("x-bz-file-retention-mode", "governance"),
            (
                "x-bz-file-retention-retain-until-timestamp",
                "4102444800000",
            ),
            ("x-bz-file-legal-hold", "off"),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let original = json_of(&response);
    let id = original["fileId"].clone();
    for (file_id, setting, status, message) in [
        (
            json!("unknown"),
            json!({}),
            StatusCode::NOT_FOUND,
            "file not found",
        ),
        (
            id.clone(),
            json!(false),
            StatusCode::BAD_REQUEST,
            "invalid fileRetention",
        ),
        (
            id.clone(),
            json!({}),
            StatusCode::BAD_REQUEST,
            "missing retention mode",
        ),
        (
            id.clone(),
            json!({"mode":"governance"}),
            StatusCode::BAD_REQUEST,
            "missing retention timestamp",
        ),
        (
            id.clone(),
            json!({"mode":"wrong","retainUntilTimestamp":4102444800000i64}),
            StatusCode::BAD_REQUEST,
            "invalid retention mode",
        ),
        (
            id.clone(),
            json!({"mode":null,"retainUntilTimestamp":4102444800000i64}),
            StatusCode::BAD_REQUEST,
            "invalid retention mode",
        ),
        (
            id.clone(),
            json!({"mode":"governance","retainUntilTimestamp":null}),
            StatusCode::BAD_REQUEST,
            "retention timestamp must be in the future",
        ),
    ] {
        let response = api(
            &sim,
            "b2_update_file_retention",
            json!({
                "fileId":file_id,"fileName":"object","fileRetention":setting
            }),
        )
        .await;
        assert_eq!(response.status(), status);
        assert_eq!(json_of(&response)["message"], message);
    }
    let metadata = api(&sim, "b2_get_file_info", json!({"fileId":id})).await;
    assert_eq!(
        json_of(&metadata)["fileRetention"],
        original["fileRetention"]
    );
    assert_eq!(json_of(&metadata)["legalHold"], original["legalHold"]);
}

#[tokio::test]
async fn notification_event_overlap_is_rejected_within_a_single_rule() {
    let sim = Simulator::new();
    let bucket = sim.seed("event-overlap");
    let payload = json!({"bucketId":bucket,"eventNotificationRules":[]});
    let wrong_method = raw(
        &sim,
        "GET",
        "/b2api/v4/b2_set_bucket_notification_rules",
        &[("authorization", TOKEN)],
        payload.to_string(),
    )
    .await;
    assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);

    let mut invalid_flag = notification_rule("flag", "docs/");
    invalid_flag["isEnabled"] = json!("true");
    let mut overlap = notification_rule("overlap", "docs/");
    overlap["eventTypes"] = json!(["b2:ObjectCreated:Upload", "b2:ObjectCreated:*"]);
    for (id, rule, error) in [
        (bucket.as_str(), overlap, "event_type_overlap"),
        (bucket.as_str(), invalid_flag, "invalid isEnabled"),
        (
            "unknown-bucket",
            notification_rule("valid", "docs/"),
            "invalid bucketId",
        ),
    ] {
        let response = api(
            &sim,
            "b2_set_bucket_notification_rules",
            json!({"bucketId":id,"eventNotificationRules":[rule]}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = json_of(&response);
        assert!(body["code"] == error || body["message"] == error, "{body}");
    }
    let fetched = raw(
        &sim,
        "GET",
        &format!("/b2api/v4/b2_get_bucket_notification_rules?bucketId={bucket}"),
        &[("authorization", TOKEN)],
        Bytes::new(),
    )
    .await;
    assert_eq!(json_of(&fetched)["eventNotificationRules"], json!([]));
}

#[tokio::test]
async fn simulator_refuses_uploads_when_bucket_retention_defaults_are_invalid() {
    let sim = Simulator::new();
    let bucket = sim.seed("retention-defaults-invalid");
    for (default, diagnostic) in [
        (json!({"mode":"unknown"}), "invalid default retention mode"),
        (
            json!({"mode":"governance"}),
            "invalid default retention period",
        ),
        (
            json!({"mode":"governance","period":{"duration":0,"unit":"days"}}),
            "invalid default retention duration",
        ),
        (
            json!({"mode":"governance","period":{"duration":1,"unit":"hours"}}),
            "invalid default retention unit",
        ),
        (
            json!({"mode":"governance","period":{"duration":i64::MAX,"unit":"years"}}),
            "default retention overflow",
        ),
        (
            json!({"mode":"governance","period":{"duration":i64::MAX,"unit":"days"}}),
            "default retention overflow",
        ),
    ] {
        {
            let mut st = sim.lock();
            let i = st.bucket_by_id(bucket.as_str()).unwrap();
            st.buckets[i]
                .file_lock_configuration
                .as_mut()
                .unwrap()
                .value = Some(json!({
                "isFileLockEnabled":true,"defaultRetention":default
            }));
        }
        let response = upload(&sim, &bucket, "object", b"content").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json_of(&response)["message"], diagnostic);
        let response = api(&sim, "b2_list_file_versions", json!({"bucketId":bucket})).await;
        assert_eq!(json_of(&response)["files"], json!([]));
    }
}

#[tokio::test]
async fn simulator_missing_download_and_copy_sources_return_not_found() {
    let sim = Simulator::new();
    let bucket = sim.seed("missing-sources");
    for path in ["/file/missing/object", "/file/missing-sources"] {
        let response = raw(&sim, "GET", path, &[("authorization", TOKEN)], Bytes::new()).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(code(&response), "not_found");
    }
    let response = api(
        &sim,
        "b2_copy_file",
        json!({
            "sourceFileId":"unknown","destinationBucketId":bucket,"fileName":"copy"
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = api(
        &sim,
        "b2_delete_file_version",
        json!({
            "fileId":"unknown","fileName":"copy"
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let listing = api(&sim, "b2_list_file_versions", json!({"bucketId":bucket})).await;
    assert_eq!(json_of(&listing)["files"], json!([]));
}

#[tokio::test]
async fn simulator_refuses_invalid_start_metadata_without_leaving_an_upload() {
    let sim = Simulator::new();
    let bucket = sim.seed("invalid-multipart-start-fields");
    for (field, value, error) in [
        (
            "customUploadTimestamp",
            json!(4),
            "invalid custom upload timestamp",
        ),
        (
            "fileInfo",
            json!({"name":4}),
            "fileInfo must map strings to strings",
        ),
        (
            "serverSideEncryption",
            json!({"mode":"SSE-C","algorithm":"AES256"}),
            "invalid customer encryption key",
        ),
    ] {
        let mut payload = json!({"bucketId":bucket,"fileName":"object","contentType":"b2/x-auto"});
        payload[field] = value;
        let response = api(&sim, "b2_start_large_file", payload).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json_of(&response)["message"], error);
    }
    let listed = api(
        &sim,
        "b2_list_unfinished_large_files",
        json!({"bucketId":bucket}),
    )
    .await;
    assert_eq!(json_of(&listed)["files"], json!([]));
}

#[tokio::test]
async fn simulator_list_filters_bucket_type_and_rejects_invalid_key_pagination() {
    let sim = Simulator::new();
    let private = sim.seed("typed-private");
    let public = sim.seed("typed-public");
    let update = api(
        &sim,
        "b2_update_bucket",
        json!({"accountId":ACCOUNT_ID,"bucketId":public,"bucketType":"allPublic"}),
    )
    .await;
    assert_eq!(update.status(), StatusCode::OK);
    for (kind, expected) in [("allPrivate", &private), ("allPublic", &public)] {
        let response = api(
            &sim,
            "b2_list_buckets",
            json!({"accountId":ACCOUNT_ID,"bucketTypes":[kind]}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let listed = json_of(&response);
        let [only] = listed["buckets"].as_array().unwrap().as_slice() else {
            panic!("one bucket must match")
        };
        assert_eq!(only["bucketId"], json!(expected));
    }

    for (field, value, diagnostic) in [
        ("maxKeyCount", json!(0), "invalid maxKeyCount"),
        ("maxKeyCount", json!(10_001), "invalid maxKeyCount"),
        (
            "startApplicationKeyId",
            json!(3),
            "invalid startApplicationKeyId",
        ),
    ] {
        let mut request = json!({"accountId":ACCOUNT_ID});
        request[field] = value;
        let response = api(&sim, "b2_list_keys", request).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json_of(&response)["message"], diagnostic);
    }
}
