#![cfg(feature = "unstable-data-plane")]
#[cfg(feature = "reqwest-backend")]
use b2_sdk::ErrorKind;
use b2_sdk::files::copy::CopyMetadata;
#[cfg(feature = "reqwest-backend")]
use b2_sdk::files::copy::CopyOptions;
#[cfg(feature = "reqwest-backend")]
use b2_sdk::types::{BucketId, FileId};
#[cfg(feature = "reqwest-backend")]
use b2_sdk::{Client, ClientOptions};
#[cfg(feature = "reqwest-backend")]
use serde_json::Value;
use std::collections::BTreeMap;
#[cfg(feature = "reqwest-backend")]
fn source() -> FileId {
    FileId::new("source-id").unwrap()
}
#[cfg(feature = "reqwest-backend")]
fn bucket() -> BucketId {
    BucketId::new("destination-id").unwrap()
}

#[test]
fn copy_replace_metadata_is_constructible_from_an_external_crate() {
    let metadata = CopyMetadata::Replace {
        content_type: "text/plain".into(),
        info: BTreeMap::new(),
    };
    assert!(matches!(metadata, CopyMetadata::Replace { .. }));
}

#[cfg(feature = "reqwest-backend")]
#[tokio::test]
async fn reqwest_lost_copy_response_is_not_replayed() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut auth, _) = listener.accept().unwrap();
        let mut input = [0u8; 8192];
        let _ = auth.read(&mut input).unwrap();
        let mut fixture: Value = serde_json::from_slice(include_bytes!(
            "../src/transport/fixtures/authorize_account_master.json"
        ))
        .unwrap();
        fixture["apiInfo"]["storageApi"]["apiUrl"] = format!("http://{address}").into();
        fixture["apiInfo"]["storageApi"]["downloadUrl"] = format!("http://{address}").into();
        let response = fixture.to_string();
        write!(
            auth,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response.len(),
            response
        )
        .unwrap();
        drop(auth);
        let (mut copy, _) = listener.accept().unwrap();
        let _ = copy.read(&mut input).unwrap();
        drop(copy); // Request reached the server; deliberately lose the response.
        listener.set_nonblocking(true).unwrap();
        let mut extra = 0;
        loop {
            loop {
                match listener.accept() {
                    Ok((socket, _)) => {
                        extra += 1;
                        drop(socket);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) => panic!("local listener failed: {error}"),
                }
            }
            if done_rx.try_recv().is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        extra
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_api_base(format!("http://{address}"))
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        client
            .files()
            .copy(&source(), &bucket(), "new", CopyOptions::default()),
    )
    .await;
    done_tx.send(()).unwrap();
    let extra = server.join().unwrap();
    let error = result.expect("copy must terminate").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert_eq!(extra, 0, "copy was replayed after its response was lost");
}
