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

#[tokio::test]
async fn name_download_transport_preserves_exact_raw_paths() {
    for path in [
        "/file/bucket/a/../b",
        "/prefix/file/bucket/./x",
        "/file/bucket/a//b",
        "/file/bucket/a%20b/%C3%A9",
    ] {
        for streaming in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut input = [0; 4096];
                let length = socket.read(&mut input).unwrap();
                let request = String::from_utf8_lossy(&input[..length]).into_owned();
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
                request.lines().next().unwrap().to_owned()
            });
            let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
            let request = Request::get(format!("http://{address}{path}"))
                .body(Bytes::new())
                .unwrap();
            if streaming {
                tokio::time::timeout(Duration::from_secs(3), transport.execute_stream(request))
                    .await
                    .unwrap()
                    .unwrap();
            } else {
                tokio::time::timeout(Duration::from_secs(3), transport.execute(request))
                    .await
                    .unwrap()
                    .unwrap();
            }
            assert_eq!(server.join().unwrap(), format!("GET {path} HTTP/1.1"));
        }
    }
}

#[tokio::test]
async fn raw_name_download_redirect_never_forwards_credentials() {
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
    let request = Request::get(format!("http://{source_addr}/file/bucket/a/../b"))
        .header("authorization", "demo-token")
        .body(Bytes::new())
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(3), transport.execute_stream(request))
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

#[tokio::test]
async fn raw_name_download_uses_configured_http_proxy() {
    if std::env::var_os("B2_TEST_PROXY_CHILD").is_some() {
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        let request = Request::get("http://127.0.0.1:1/file/bucket/a/../b")
            .body(Bytes::new())
            .unwrap();
        let response =
            tokio::time::timeout(Duration::from_secs(3), transport.execute_stream(request))
                .await
                .expect("proxy request timed out")
                .expect("proxy request failed");
        assert_eq!(response.status(), 200);
        return;
    }
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = proxy.local_addr().unwrap();
    proxy.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match proxy.accept() {
                Ok((mut socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let mut bytes = [0; 4096];
                    let length = socket.read(&mut bytes).unwrap();
                    let request = String::from_utf8_lossy(&bytes[..length]).into_owned();
                    socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
                    return Some(request);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("proxy accept: {e}"),
            }
        }
    });
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "raw_name_download_uses_configured_http_proxy",
            "--nocapture",
        ])
        .env("B2_TEST_PROXY_CHILD", "1")
        .env(
            "HTTP_PROXY",
            format!("http://proxyuser:proxypass@{address}"),
        )
        .env(
            "http_proxy",
            format!("http://proxyuser:proxypass@{address}"),
        )
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .output()
        .unwrap();
    let received = server.join().unwrap();
    assert!(
        output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let request = received.expect("proxy did not receive a connection");
    assert_eq!(
        request.lines().next(),
        Some("GET http://127.0.0.1:1/file/bucket/a/../b HTTP/1.1")
    );
    assert!(
        request
            .to_ascii_lowercase()
            .contains("proxy-authorization: basic chjvehl1c2vyonbyb3h5cgfzcw==")
    );
}

#[tokio::test]
async fn raw_name_download_uses_https_proxy_tunnel_without_sending_token_in_connect() {
    if std::env::var_os("B2_TEST_HTTPS_PROXY_CHILD").is_some() {
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        let request = Request::get("https://127.0.0.1:1/file/bucket/a/../b")
            .header("authorization", "demo-token")
            .body(Bytes::new())
            .unwrap();
        // The test proxy closes after CONNECT, so TLS must fail without sending a request body.
        assert!(
            tokio::time::timeout(Duration::from_secs(3), transport.execute_stream(request))
                .await
                .expect("proxy tunnel timed out")
                .is_err()
        );
        return;
    }
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = proxy.local_addr().unwrap();
    proxy.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match proxy.accept() {
                Ok((mut socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let mut bytes = [0; 4096];
                    let length = socket.read(&mut bytes).unwrap();
                    let request = String::from_utf8_lossy(&bytes[..length]).into_owned();
                    socket
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .unwrap();
                    return Some(request);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("proxy accept: {e}"),
            }
        }
    });
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "raw_name_download_uses_https_proxy_tunnel_without_sending_token_in_connect",
            "--nocapture",
        ])
        .env("B2_TEST_HTTPS_PROXY_CHILD", "1")
        .env(
            "HTTPS_PROXY",
            format!("http://proxyuser:proxypass@{address}"),
        )
        .env(
            "https_proxy",
            format!("http://proxyuser:proxypass@{address}"),
        )
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .output()
        .unwrap();
    let received = server.join().unwrap();
    assert!(
        output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let request = received.expect("proxy did not receive a connection");
    assert!(request.starts_with("CONNECT 127.0.0.1:1 HTTP/1.1\r\n"));
    assert!(
        request
            .to_ascii_lowercase()
            .contains("proxy-authorization: basic chjvehl1c2vyonbyb3h5cgfzcw==")
    );
    assert!(
        !request
            .to_ascii_lowercase()
            .contains("authorization: demo-token")
    );
}

#[tokio::test]
async fn raw_name_download_honors_no_proxy() {
    if let Ok(address) = std::env::var("B2_TEST_BYPASS_CHILD") {
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        let request = Request::get(format!("http://{address}/file/bucket/a/../b"))
            .body(Bytes::new())
            .unwrap();
        let response =
            tokio::time::timeout(Duration::from_secs(3), transport.execute_stream(request))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(response.status(), 200);
        return;
    }
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    origin.set_nonblocking(true).unwrap();
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_address = proxy.local_addr().unwrap();
    proxy.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match origin.accept() {
                Ok((mut socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let mut input = [0; 4096];
                    let length = socket.read(&mut input).unwrap();
                    let request = String::from_utf8_lossy(&input[..length]).into_owned();
                    socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
                    return Some(request.lines().next().unwrap().to_owned());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("origin accept: {e}"),
            }
        }
    });
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "raw_name_download_honors_no_proxy",
            "--nocapture",
        ])
        .env("B2_TEST_BYPASS_CHILD", address.to_string())
        .env("HTTP_PROXY", format!("http://{proxy_address}"))
        .env("http_proxy", format!("http://{proxy_address}"))
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .output()
        .unwrap();
    let received = server.join().unwrap();
    assert!(
        output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(
        received.as_deref(),
        Some("GET /file/bucket/a/../b HTTP/1.1")
    );
    assert_eq!(
        proxy.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn raw_name_download_reuses_proxy_connections() {
    if std::env::var_os("B2_TEST_PROXY_POOL_CHILD").is_some() {
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        for path in ["/file/bucket/a/../b", "/file/bucket/./x"] {
            let request = Request::get(format!("http://127.0.0.1:1{path}"))
                .body(Bytes::new())
                .unwrap();
            let response =
                tokio::time::timeout(Duration::from_secs(3), transport.execute_stream(request))
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(response.status(), 200);
            let mut body = response.into_body();
            while let Some(chunk) = body.next().await {
                chunk.unwrap();
            }
            tokio::task::yield_now().await;
        }
        return;
    }
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = proxy.local_addr().unwrap();
    proxy.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        let mut connections = 0;
        let mut requests = Vec::new();
        while requests.len() < 2 && std::time::Instant::now() < deadline {
            match proxy.accept() {
                Ok((mut socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    connections += 1;
                    socket
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    loop {
                        let mut data = Vec::new();
                        let mut byte = [0; 1];
                        while !data.ends_with(b"\r\n\r\n") {
                            match socket.read(&mut byte) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => data.push(byte[0]),
                            }
                        }
                        if data.is_empty() {
                            break;
                        }
                        requests.push(String::from_utf8_lossy(&data).into_owned());
                        socket
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx")
                            .unwrap();
                        if requests.len() == 2 {
                            break;
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => panic!("proxy accept: {e}"),
            }
        }
        (connections, requests)
    });
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "raw_name_download_reuses_proxy_connections",
            "--nocapture",
        ])
        .env("B2_TEST_PROXY_POOL_CHILD", "1")
        .env("HTTP_PROXY", format!("http://{address}"))
        .env("http_proxy", format!("http://{address}"))
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .output()
        .unwrap();
    let (connections, requests) = server.join().unwrap();
    assert!(
        output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(requests.len(), 2);
    assert_eq!(
        connections, 1,
        "proxy connection was not reused: {requests:?}"
    );
}
#[tokio::test]
async fn raw_name_download_preserves_compressed_response_bytes() {
    let expected: &[u8] = &[
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 75, 76, 74, 6, 0, 194, 65, 36, 53, 3, 0, 0, 0,
    ];
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut input = [0; 4096];
        let _ = socket.read(&mut input).unwrap();
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n", expected.len()).unwrap();
        socket.write_all(expected).unwrap();
    });
    let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
    let request = Request::get(format!("http://{address}/file/bucket/a/../b"))
        .body(Bytes::new())
        .unwrap();
    let response = transport.execute_stream(request).await.unwrap();
    assert_eq!(response.headers()["content-encoding"], "gzip");
    let chunks: Vec<_> = response.into_body().collect().await;
    let actual: Vec<u8> = chunks
        .into_iter()
        .flat_map(|v| v.unwrap().to_vec())
        .collect();
    assert_eq!(actual, expected);
    server.join().unwrap();
}
