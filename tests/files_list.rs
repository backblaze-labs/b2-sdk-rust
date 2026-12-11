#![cfg(feature = "unstable-data-plane")]
//! File listing contracts using scripted transport responses.
use b2_sdk::files::{FileEntry, ListOptions};
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::BucketId;
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{Request, Response};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Mock {
    calls: Mutex<Vec<(String, serde_json::Value)>>,
}
impl HttpTransport for Mock {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        let body = if path.ends_with("b2_authorize_account") {
            include_str!("../src/transport/fixtures/authorize_account_master.json")
        } else {
            self.calls
                .lock()
                .unwrap()
                .push((path, serde_json::from_slice(request.body()).unwrap()));
            include_str!("fixtures/v4/list_file_names.json")
        };
        Box::pin(async move { Ok(Response::new(Bytes::copy_from_slice(body.as_bytes()))) })
    }
}

#[tokio::test]
async fn list_names_request_and_order() {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let options = ListOptions::default()
        .with_prefix("p/")
        .with_delimiter("/")
        .with_page_size(2);
    let stream = client.files().list_names(&bucket, options).unwrap();
    assert!(mock.calls.lock().unwrap().is_empty());
    let entries: Vec<_> = stream.take(2).collect().await;
    let names: Vec<_> = entries
        .into_iter()
        .map(|entry| match entry.unwrap() {
            FileEntry::File(file) => file.file_name,
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(names, ["a.txt", "big.bin"]);
    assert_eq!(
        mock.calls.lock().unwrap().as_slice(),
        &[(
            "/b2api/v4/b2_list_file_names".into(),
            serde_json::json!({"bucketId":"4a48fe8875c6214145260818","prefix":"p/","delimiter":"/","maxFileCount":2})
        )]
    );
}

#[derive(Debug)]
struct Scripted {
    script: Mutex<std::collections::VecDeque<(u16, serde_json::Value)>>,
    calls: Mutex<Vec<(String, serde_json::Value)>>,
    authorizes: std::sync::atomic::AtomicUsize,
}
impl HttpTransport for Scripted {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        use std::sync::atomic::Ordering;
        let path = request.uri().path().to_owned();
        let (status, body) = if path.ends_with("b2_authorize_account") {
            self.authorizes.fetch_add(1, Ordering::SeqCst);
            (
                200,
                include_str!("../src/transport/fixtures/authorize_account_master.json").to_owned(),
            )
        } else {
            self.calls
                .lock()
                .unwrap()
                .push((path, serde_json::from_slice(request.body()).unwrap()));
            let (status, body) = self
                .script
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected listing request");
            (status, body.to_string())
        };
        Box::pin(async move {
            Ok(Response::builder()
                .status(status)
                .body(Bytes::from(body))
                .unwrap())
        })
    }
}
async fn scripted(pages: Vec<(u16, serde_json::Value)>) -> (Client, Arc<Scripted>, BucketId) {
    let mock = Arc::new(Scripted {
        script: Mutex::new(pages.into()),
        calls: Mutex::new(vec![]),
        authorizes: std::sync::atomic::AtomicUsize::new(0),
    });
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    (client, mock, BucketId::new("bucket").unwrap())
}
fn row(name: &str, id: &str, action: &str) -> serde_json::Value {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/v4/list_file_names.json")).unwrap();
    let mut row = fixture["files"][0].clone();
    row["fileName"] = name.into();
    row["fileId"] = id.into();
    row["action"] = action.into();
    row
}
fn page(rows: Vec<serde_json::Value>, next: Option<&str>, id: Option<&str>) -> serde_json::Value {
    serde_json::json!({"files":rows,"nextFileName":next,"nextFileId":id})
}

#[tokio::test]
async fn short_page_does_not_stop() {
    let (client, mock, bucket) = scripted(vec![
        (
            200,
            page(
                vec![
                    row("a", "1", "upload"),
                    row("b", "2", "upload"),
                    row("c", "3", "upload"),
                ],
                Some("d"),
                None,
            ),
        ),
        (200, page(vec![row("d", "4", "upload")], Some("e"), None)),
        (
            200,
            page(
                vec![row("e", "5", "upload"), row("f", "6", "upload")],
                Some("g"),
                None,
            ),
        ),
        (200, page(vec![], None, None)),
    ])
    .await;
    let entries: Vec<_> = client
        .files()
        .list_names(&bucket, ListOptions::default().with_page_size(10))
        .unwrap()
        .collect()
        .await;
    assert_eq!(entries.len(), 6);
    assert!(
        entries
            .into_iter()
            .all(|e| matches!(e, Ok(FileEntry::File(_))))
    );
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[1].1["startFileName"], "d");
    assert_eq!(calls[3].1["startFileName"], "g");
}

#[tokio::test]
async fn stream_is_lazy_and_drop_stops() {
    let (client, mock, bucket) = scripted(vec![(
        200,
        page(
            vec![row("a", "1", "upload"), row("b", "2", "upload")],
            Some("c"),
            None,
        ),
    )])
    .await;
    let stream = client
        .files()
        .list_names(&bucket, ListOptions::default())
        .unwrap();
    assert!(mock.calls.lock().unwrap().is_empty());
    let mut stream = Box::pin(stream);
    assert!(stream.next().await.unwrap().is_ok());
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
    drop(stream);
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn list_versions_follows_both_cursor_fields() {
    let (client, mock, bucket) = scripted(vec![
        (
            200,
            page(vec![row("a", "1", "upload")], Some("a"), Some("2")),
        ),
        (200, page(vec![row("a", "2", "hide")], Some("a"), Some("3"))),
        (200, page(vec![row("a", "3", "upload")], None, None)),
    ])
    .await;
    let entries: Vec<_> = client
        .files()
        .list_versions(&bucket, ListOptions::default())
        .unwrap()
        .collect()
        .await;
    assert_eq!(entries.len(), 3);
    assert!(matches!(&entries[1], Ok(FileEntry::HideMarker(_))));
    assert!(matches!(&entries[2], Ok(FileEntry::File(_))));
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[0].0, "/b2api/v4/b2_list_file_versions");
    assert_eq!(calls[1].1["startFileName"], "a");
    assert_eq!(calls[1].1["startFileId"], "2");
    assert_eq!(calls[2].1["startFileName"], "a");
    assert_eq!(calls[2].1["startFileId"], "3");
}

#[tokio::test]
async fn delimiter_yields_folder_entries_and_versions_expose_actions() {
    let folder =
        serde_json::json!({"fileName":"path/","action":"folder","fileId":null,"uploadTimestamp":0});
    let (client, _, bucket) = scripted(vec![(
        200,
        page(
            vec![
                folder,
                row("a", "1", "hide"),
                row("b", "2", "start"),
                row("c", "3", "copy"),
                row("d", "4", "future-action"),
            ],
            None,
            None,
        ),
    )])
    .await;
    let entries: Vec<_> = client
        .files()
        .list_versions(&bucket, ListOptions::default().with_delimiter("/"))
        .unwrap()
        .collect()
        .await;
    assert!(matches!(&entries[0],Ok(FileEntry::Folder(name)) if name=="path/"));
    assert!(matches!(&entries[1], Ok(FileEntry::HideMarker(_))));
    assert!(matches!(&entries[2], Ok(FileEntry::Started(_))));
    assert!(matches!(&entries[3], Ok(FileEntry::File(_))));
    assert!(matches!(&entries[4], Ok(FileEntry::Unknown(_))));
}

#[tokio::test]
async fn error_item_then_end() {
    let (client, mock, bucket) = scripted(vec![
        (200, page(vec![row("a", "1", "upload")], Some("b"), None)),
        (
            403,
            serde_json::json!({"status":403,"code":"unauthorized","message":"denied"}),
        ),
    ])
    .await;
    let stream = client
        .files()
        .list_names(&bucket, ListOptions::default())
        .unwrap();
    futures_util::pin_mut!(stream);
    assert!(stream.next().await.unwrap().is_ok());
    let error = stream.next().await.unwrap().unwrap_err();
    assert_eq!(error.status(), Some(403));
    assert!(stream.next().await.is_none());
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn non_advancing_empty_page_errors() {
    let (client, mock, bucket) = scripted(vec![
        (200, page(vec![], Some("same"), None)),
        (200, page(vec![], Some("same"), None)),
    ])
    .await;
    let stream = client
        .files()
        .list_names(&bucket, ListOptions::default())
        .unwrap();
    futures_util::pin_mut!(stream);
    let error = stream.next().await.unwrap().unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(format!("{error}").contains("did not advance"));
    assert!(stream.next().await.is_none());
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn non_advancing_nonempty_name_page_errors_without_repeating_entries() {
    let (client, mock, bucket) = scripted(vec![
        (
            200,
            page(vec![row("first", "1", "upload")], Some("same"), None),
        ),
        (
            200,
            page(vec![row("again", "2", "upload")], Some("same"), None),
        ),
    ])
    .await;
    let stream = client
        .files()
        .list_names(&bucket, ListOptions::default())
        .unwrap();
    futures_util::pin_mut!(stream);
    assert!(stream.next().await.unwrap().is_ok());
    let error = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
        .await
        .expect("listing must finish polling")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(format!("{error}").contains("did not advance"));
    assert!(stream.next().await.is_none());
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].1["startFileName"], "same");
}

#[tokio::test]
async fn non_advancing_nonempty_version_page_errors_without_repeating_entries() {
    let (client, mock, bucket) = scripted(vec![
        (
            200,
            page(
                vec![row("first", "1", "upload")],
                Some("same"),
                Some("cursor-id"),
            ),
        ),
        (
            200,
            page(
                vec![row("again", "2", "upload")],
                Some("same"),
                Some("cursor-id"),
            ),
        ),
    ])
    .await;
    let stream = client
        .files()
        .list_versions(&bucket, ListOptions::default())
        .unwrap();
    futures_util::pin_mut!(stream);
    assert!(stream.next().await.unwrap().is_ok());
    let error = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
        .await
        .expect("listing must finish polling")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(format!("{error}").contains("did not advance"));
    assert!(stream.next().await.is_none());
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].1["startFileName"], "same");
    assert_eq!(calls[1].1["startFileId"], "cursor-id");
}

#[tokio::test]
async fn refresh_mid_listing_resumes_cursor() {
    use std::sync::atomic::Ordering;
    let (client, mock, bucket) = scripted(vec![
        (200, page(vec![row("a", "1", "upload")], Some("b"), None)),
        (
            401,
            serde_json::json!({"status":401,"code":"expired_auth_token","message":"expired"}),
        ),
        (200, page(vec![row("b", "2", "upload")], None, None)),
    ])
    .await;
    let entries: Vec<_> = client
        .files()
        .list_names(&bucket, ListOptions::default())
        .unwrap()
        .collect()
        .await;
    assert_eq!(entries.len(), 2);
    assert!(entries.into_iter().all(|e| e.is_ok()));
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[1].1["startFileName"], "b");
    assert_eq!(calls[2].1["startFileName"], "b");
    assert_eq!(mock.authorizes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn default_page_size_1000_clamp_and_zero_rejected() {
    let (client, mock, bucket) = scripted(vec![
        (200, page(vec![], None, None)),
        (200, page(vec![], None, None)),
        (200, page(vec![], None, None)),
    ])
    .await;
    assert!(
        client
            .files()
            .list_names(&bucket, ListOptions::default().with_page_size(0))
            .is_err()
    );
    assert!(mock.calls.lock().unwrap().is_empty());
    for options in [
        ListOptions::default(),
        ListOptions::default().with_page_size(10001),
        ListOptions::default().with_page_size(9),
    ] {
        let entries: Vec<_> = client
            .files()
            .list_names(&bucket, options)
            .unwrap()
            .collect()
            .await;
        assert!(entries.is_empty());
    }
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[0].1["maxFileCount"], 1000);
    assert_eq!(calls[1].1["maxFileCount"], 10000);
    assert_eq!(calls[2].1["maxFileCount"], 9);
}

#[tokio::test]
async fn file_listing_stream_and_builder_are_send() {
    let (client, _, bucket) = scripted(vec![(200, page(vec![], None, None))]).await;
    fn assert_send<T: Send>(_: &T) {}
    let options = ListOptions::default();
    assert_send(&options);
    let stream = client.files().list_names(&bucket, options).unwrap();
    assert_send(&stream);
    let task = tokio::spawn(async move { stream.collect::<Vec<_>>().await });
    assert!(task.await.unwrap().is_empty());
}

#[test]
fn unknown_entry_debug_does_not_expose_customer_key_fingerprint() {
    let value = serde_json::json!({"action":"future", "serverSideEncryption":{"customerKeyMd5":"fingerprint-canary"}});
    let entry = FileEntry::Unknown(value.clone());
    let debug = format!("{entry:?}");
    assert!(
        debug.contains("Unknown") && debug.contains("[REDACTED]"),
        "{debug}"
    );
    assert!(!debug.contains("fingerprint-canary"));
    match entry {
        FileEntry::Unknown(raw) => assert_eq!(raw, value),
        _ => panic!("unexpected variant"),
    }
}

#[tokio::test]
async fn cycle_of_three_file_cursors_returns_error() {
    let pages = ["A", "B", "C", "A"]
        .into_iter()
        .map(|cursor| {
            (
                200,
                page(vec![row(cursor, cursor, "upload")], Some(cursor), None),
            )
        })
        .collect();
    let (client, mock, bucket) = scripted(pages).await;
    let stream = client
        .files()
        .list_names(&bucket, ListOptions::default())
        .unwrap();
    futures_util::pin_mut!(stream);
    for _ in 0..3 {
        assert!(stream.next().await.unwrap().is_ok());
    }
    let error = stream.next().await.unwrap().unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(format!("{error}").contains("did not advance"));
    assert!(stream.next().await.is_none());
    assert_eq!(mock.calls.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn cycle_through_empty_file_pages_returns_error() {
    let pages = ["A", "B", "C", "A"]
        .into_iter()
        .map(|cursor| (200, page(vec![], Some(cursor), None)))
        .chain([(
            200,
            page(vec![row("unexpected", "id", "upload")], None, None),
        )])
        .collect();
    let (client, mock, bucket) = scripted(pages).await;
    let stream = client
        .files()
        .list_names(&bucket, ListOptions::default())
        .unwrap();
    futures_util::pin_mut!(stream);
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
        .await
        .unwrap();
    let error = result.unwrap().unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(format!("{error}").contains("did not advance"));
    assert!(stream.next().await.is_none());
    assert_eq!(mock.calls.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn version_listing_distinguishes_same_name_with_different_ids() {
    let (client, mock, bucket) = scripted(vec![
        (
            200,
            page(vec![row("one", "1", "upload")], Some("same"), Some("id1")),
        ),
        (
            200,
            page(vec![row("two", "2", "upload")], Some("same"), Some("id2")),
        ),
        (
            200,
            page(vec![row("three", "3", "upload")], Some("same"), Some("id1")),
        ),
    ])
    .await;
    let stream = client
        .files()
        .list_versions(&bucket, ListOptions::default())
        .unwrap();
    futures_util::pin_mut!(stream);
    assert!(stream.next().await.unwrap().is_ok());
    assert!(stream.next().await.unwrap().is_ok());
    let error = stream.next().await.unwrap().unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert_eq!(mock.calls.lock().unwrap().len(), 3);
}
