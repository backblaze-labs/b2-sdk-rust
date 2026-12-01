#![cfg(feature = "reqwest-backend")]
//! A local wire test proves the reqwest transport delivers bytes before the response ends.
use b2_sdk::transport::host::HostPolicy;
use b2_sdk::transport::{HttpTransport, ReqwestTransport};
use bytes::Bytes;
use futures_util::StreamExt;
use http::Request;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

#[tokio::test]
async fn reqwest_stream_delivers_before_full_response_is_sent() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (send, receive) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut input = [0; 4096];
        let _ = socket.read(&mut input).unwrap();
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabc")
            .unwrap();
        socket.flush().unwrap();
        receive.recv_timeout(Duration::from_secs(5)).unwrap();
        socket.write_all(b"def").unwrap();
    });
    let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
    let request = Request::get(format!("http://{address}/stream"))
        .body(Bytes::new())
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(3), transport.execute_stream(request))
        .await
        .expect("response headers must arrive before the complete body")
        .unwrap();
    let mut body = response.into_body();
    let first = tokio::time::timeout(Duration::from_secs(3), body.next())
        .await
        .expect("first chunk must arrive before the second is sent")
        .unwrap()
        .unwrap();
    assert_eq!(first, Bytes::from_static(b"abc"));
    send.send(()).unwrap();
    let second = tokio::time::timeout(Duration::from_secs(3), body.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(second, Bytes::from_static(b"def"));
    assert!(body.next().await.is_none());
    server.join().unwrap();
}

#[tokio::test]
async fn content_encodings_are_not_decoded_when_reqwest_features_are_unified() {
    let fixtures: &[(&str, &[u8])] = &[
        (
            "gzip",
            &[
                31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 75, 76, 74, 6, 0, 194, 65, 36, 53, 3, 0, 0, 0,
            ],
        ),
        ("br", &[15, 1, 128, 97, 98, 99, 3]),
        ("deflate", &[120, 156, 75, 76, 74, 6, 0, 2, 77, 1, 39]),
        (
            "zstd",
            &[
                40, 181, 47, 253, 4, 88, 25, 0, 0, 97, 98, 99, 153, 9, 119, 173,
            ],
        ),
    ];
    for &(encoding, expected) in fixtures {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut input = [0; 4096];
            let _ = socket.read(&mut input).unwrap();
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Encoding: {encoding}\r\nConnection: close\r\n\r\n",
                expected.len()
            );
            socket.write_all(headers.as_bytes()).unwrap();
            socket.write_all(expected).unwrap();
        });
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        let request = Request::get(format!("http://{address}/encoded"))
            .body(Bytes::new())
            .unwrap();
        let response = transport.execute_stream(request).await.unwrap();
        let chunks: Vec<_> = response.into_body().collect().await;
        let actual: Vec<u8> = chunks
            .into_iter()
            .flat_map(|v| v.unwrap().to_vec())
            .collect();
        assert_eq!(actual, expected, "{encoding} was decoded");
        server.join().unwrap();
    }
}

#[tokio::test]
async fn redirect_response_is_returned_without_forwarding_credentials() {
    let source = TcpListener::bind("127.0.0.1:0").unwrap();
    let source_addr = source.local_addr().unwrap();
    let destination = TcpListener::bind("127.0.0.1:0").unwrap();
    destination.set_nonblocking(true).unwrap();
    let destination_addr = destination.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = source.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut input = [0; 4096];
        let length = socket.read(&mut input).unwrap();
        let request = String::from_utf8_lossy(&input[..length]).to_ascii_lowercase();
        assert!(request.contains("authorization: demo-token"));
        write!(socket, "HTTP/1.1 302 Found\r\nLocation: http://{destination_addr}/other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    });
    let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
    let request = Request::get(format!("http://{source_addr}/source"))
        .header("authorization", "demo-token")
        .body(Bytes::new())
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(3), transport.execute(request))
        .await
        .expect("redirect must not be followed")
        .unwrap();
    assert_eq!(response.status(), 302);
    server.join().unwrap();
    assert_eq!(
        destination.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
