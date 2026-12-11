use super::*;

#[derive(Debug)]
struct BufferedOnly;

impl HttpTransport for BufferedOnly {
    fn execute(
        &self,
        _request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async { Ok(Response::new(Bytes::from_static(b"buffered"))) })
    }
}

#[tokio::test]
async fn buffered_transport_does_not_emulate_streaming() {
    let buffered = BufferedOnly
        .execute(Request::new(Bytes::new()))
        .await
        .unwrap();
    assert_eq!(buffered.body(), &Bytes::from_static(b"buffered"));
    let body: RequestBody = Box::pin(futures_util::stream::empty());
    let error = BufferedOnly
        .execute_upload(Request::new(body))
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "transport error: streaming upload not supported by transport"
    );
    #[cfg(feature = "unstable-data-plane")]
    assert!(error.is_upload_unsupported());
    assert!(!error.is_outcome_unknown());
    let result = BufferedOnly
        .execute_stream(Request::new(Bytes::new()))
        .await;
    assert!(
        matches!(result, Err(error) if error.to_string() == "transport error: streaming response not supported by transport")
    );
}

#[cfg(feature = "reqwest-backend")]
#[test]
fn transport_classification_preserves_only_sanitized_diagnostics() {
    let connection = TransportError::new("unexpected transport data");
    assert_eq!(connection.sanitized_diagnostic(), None);
    assert!(!connection.is_outcome_unknown());
    let unknown = TransportError::outcome_unknown("transport data after send");
    assert_eq!(unknown.sanitized_diagnostic(), None);
    assert!(unknown.is_outcome_unknown());

    let oversized = TransportError::response_too_large();
    assert_eq!(
        oversized.sanitized_diagnostic(),
        Some("buffered response is too large")
    );
    assert!(oversized.is_response_too_large());
    assert!(!oversized.is_outcome_unknown());
    assert!(!unknown.is_response_too_large());
}

mod migrated_host_validation_tests {
    use b2_sdk::transport::host::{HostPolicy, validate};

    #[test]
    fn accepts_backblaze_https() {
        assert!(validate("https://api000.backblazeb2.com", HostPolicy::Strict).is_ok());
        assert!(validate("https://f000.backblazeb2.com/file/x", HostPolicy::Strict).is_ok());
        assert!(validate("https://api.backblazeb2.com", HostPolicy::Strict).is_ok());
        assert!(validate("https://s3.us-west-000.backblazeb2.com", HostPolicy::Strict).is_ok());
        assert!(
            validate(
                "https://s3.eu-central-003.backblazeb2.com",
                HostPolicy::Strict
            )
            .is_ok()
        );
        assert!(validate("https://api000.backblazeb2.com:443", HostPolicy::Strict).is_ok());
    }

    #[test]
    fn rejects_non_api_backblaze_hosts() {
        for host in [
            "help.backblaze.com",
            "www.backblaze.com",
            "account.backblaze.com",
            "help.backblazeb2.com",
            "api.evil.backblazeb2.com",
            "f12.evil.backblazeb2.com",
            "pod-help.backblaze.com",
            "api1.backblazeb2.com",
            "f12.backblazeb2.com",
            "s3.us-west-1.backblazeb2.com",
            "pod-1-2-3.backblaze.com",
        ] {
            assert!(
                validate(
                    &format!("https://{host}/b2api/v4/b2_authorize_account"),
                    HostPolicy::Strict
                )
                .is_err(),
                "accepted non-API host: {host}"
            );
        }
    }

    #[test]
    fn resolved_backblaze_endpoints_accept_api_hosts_and_reject_lookalikes() {
        for trusted in [
            "https://f000.backblazeb2.com/path",
            "https://pod-000-1000-00.backblaze.com/path",
            "https://pod-000-1000-00.backblaze.com:443/path",
        ] {
            assert!(
                validate(trusted, HostPolicy::Strict).is_ok(),
                "expected trusted host: {trusted}"
            );
        }
        for untrusted in [
            "https://backblazeb2.com/path",
            "https://backblaze.com/path",
            "http://pod-000-1000-00.backblaze.com/path",
            "https://user:secret@pod-000-1000-00.backblaze.com/path",
            "https://pod.backblaze.com.evil.com/path",
            "https://notbackblaze.com/path",
            "https://backblazeb2.com.evil.com/path",
            "https://pod-000-1000-00.backblaze.com:8443/path",
            "https://pod-000-1000-00.backblaze.com:65536/path",
            "https://pod-000-1000-00.backblaze.com:notaport/path",
        ] {
            assert!(
                validate(untrusted, HostPolicy::Strict).is_err(),
                "expected rejection: {untrusted}"
            );
        }
    }

    #[test]
    fn host_matching_is_case_insensitive_and_rejects_mixed_case_lookalikes() {
        for trusted in [
            "https://API000.BackblazeB2.com/path",
            "https://Pod-000-1000-00.BACKBLAZE.COM/path",
        ] {
            assert!(
                validate(trusted, HostPolicy::Strict).is_ok(),
                "expected trusted host: {trusted}"
            );
        }
        for untrusted in [
            "https://Evil.COM/BackblazeB2.com",
            "https://NotBackblaze.COM/path",
        ] {
            assert!(
                validate(untrusted, HostPolicy::Strict).is_err(),
                "expected rejection: {untrusted}"
            );
        }
    }

    #[test]
    fn strict_host_rejects_invalid_explicit_ports() {
        for url in [
            "https://api.backblazeb2.com:65536/path",
            "https://api.backblazeb2.com:notaport/path",
            "https://api.backblazeb2.com:+443/path",
        ] {
            assert!(
                validate(url, HostPolicy::Strict).is_err(),
                "expected rejection: {url}"
            );
        }
    }

    #[test]
    fn rejects_http_and_userinfo_and_lookalikes() {
        for bad in [
            "http://api000.backblazeb2.com",
            "https://user:pass@api000.backblazeb2.com",
            "https://backblazeb2.com.attacker.tld",
            "https://evil.com/backblazeb2.com",
            "https://xbackblazeb2.com",
            "https://api000.backblazeb2.com:8443",
        ] {
            assert!(
                validate(bad, HostPolicy::Strict).is_err(),
                "should reject {bad}"
            );
        }
    }

    #[test]
    fn danger_allows_simulator_url_but_still_blocks_userinfo() {
        assert!(validate("http://b2sim.invalid", HostPolicy::Danger).is_ok());
        assert!(validate("https://user:pass@b2sim.invalid", HostPolicy::Danger).is_err());
    }
}

#[cfg(feature = "reqwest-backend")]
mod migrated_stream_tests {
    //! A local wire test proves the reqwest transport delivers bytes before the response ends.
    use b2_sdk::transport::host::HostPolicy;
    use b2_sdk::transport::{HttpTransport, ReqwestTransport};
    use bytes::Bytes;
    use futures_util::StreamExt;
    use http::Request;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::time::Duration;

    // Bound the child process rather than starting a listener deadline before the child is scheduled.
    fn run_proxy_child(
        command: &mut std::process::Command,
        wake: SocketAddr,
    ) -> std::process::Output {
        use std::process::Stdio;
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let output = child.wait_with_output().unwrap();
                let _ = TcpStream::connect_timeout(&wake, Duration::from_secs(1));
                panic!(
                    "proxy child timed out: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        if !output.status.success() {
            let _ = TcpStream::connect_timeout(&wake, Duration::from_secs(1));
        }
        output
    }

    fn serve_one(listener: TcpListener, reply: &'static [u8]) -> Option<String> {
        let (mut socket, _) = listener.accept().ok()?;
        socket.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
        let mut data = [0; 4096];
        let length = socket.read(&mut data).ok()?;
        if length == 0 {
            return None;
        }
        socket.write_all(reply).ok()?;
        Some(String::from_utf8_lossy(&data[..length]).into_owned())
    }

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
        let response =
            tokio::time::timeout(Duration::from_secs(3), transport.execute_stream(request))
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
                    31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 75, 76, 74, 6, 0, 194, 65, 36, 53, 3, 0, 0,
                    0,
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
                let server =
                    std::thread::spawn(move || {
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
        let response =
            tokio::time::timeout(Duration::from_secs(3), transport.execute_stream(request))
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
            if std::env::var_os("B2_TEST_DELAY_PROXY_CHILD").is_some() {
                std::thread::sleep(Duration::from_millis(5500));
            }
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
        let server = std::thread::spawn(move || {
            serve_one(
                proxy,
                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
        });
        let output = run_proxy_child(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "transport::tests::migrated_stream_tests::raw_name_download_uses_configured_http_proxy",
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
                .env_remove("https_proxy"),
            address,
        );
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
    async fn raw_name_download_proxy_header_stall_uses_transfer_timeout() {
        if std::env::var_os("B2_TEST_PROXY_STALL_CHILD").is_some() {
            let transport = ReqwestTransport::builder()
                .host_policy(HostPolicy::Danger)
                .timeout_transfer(Duration::from_millis(50))
                .build()
                .unwrap();
            let request = Request::get("http://127.0.0.1:1/file/bucket/name")
                .body(Bytes::new())
                .unwrap();
            let result = tokio::time::timeout(
                Duration::from_millis(150),
                transport.execute_stream(request),
            )
            .await
            .expect("the transport must time out before the outer test deadline");
            let error = match result {
                Ok(_) => panic!("a stalled proxy response must fail"),
                Err(error) => error,
            };
            assert_eq!(
                b2_sdk::Error::from(error).kind(),
                b2_sdk::ErrorKind::Timeout
            );
            return;
        }
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = proxy.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = proxy.accept().unwrap();
            let mut input = [0; 4096];
            let _ = socket.read(&mut input).unwrap();
            std::thread::sleep(Duration::from_millis(250));
        });
        let output = run_proxy_child(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "transport::tests::migrated_stream_tests::raw_name_download_proxy_header_stall_uses_transfer_timeout",
                    "--nocapture",
                ])
                .env("B2_TEST_PROXY_STALL_CHILD", "1")
                .env("HTTP_PROXY", format!("http://{address}"))
                .env("http_proxy", format!("http://{address}"))
                .env("NO_PROXY", "")
                .env("no_proxy", "")
                .env_remove("ALL_PROXY")
                .env_remove("all_proxy"),
            address,
        );
        server.join().unwrap();
        assert!(
            output.status.success(),
            "proxy child failed: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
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
        let server = std::thread::spawn(move || {
            serve_one(proxy, b"HTTP/1.1 200 Connection Established\r\n\r\n")
        });
        let output = run_proxy_child(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "transport::tests::migrated_stream_tests::raw_name_download_uses_https_proxy_tunnel_without_sending_token_in_connect",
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
                .env_remove("http_proxy"),
            address,
        );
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
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_address = proxy.local_addr().unwrap();
        proxy.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            serve_one(
                origin,
                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .and_then(|request| request.lines().next().map(str::to_owned))
        });
        let output = run_proxy_child(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "transport::tests::migrated_stream_tests::raw_name_download_honors_no_proxy",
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
                .env_remove("https_proxy"),
            address,
        );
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
        let server = std::thread::spawn(move || {
            let (mut socket, _) = proxy.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut requests = Vec::new();
            while requests.len() < 2 {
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
                if socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx")
                    .is_err()
                {
                    break;
                }
            }
            (proxy, requests)
        });
        let output = run_proxy_child(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "transport::tests::migrated_stream_tests::raw_name_download_reuses_proxy_connections",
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
                .env_remove("https_proxy"),
            address,
        );
        let (listener, requests) = server.join().unwrap();
        assert!(
            output.status.success(),
            "child failed: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(requests.len(), 2);
        // Both requests arrived on the one accepted socket; a second connection must not be queued.
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn raw_transport_debug_identifies_its_pool() {
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        assert!(format!("{transport:?}").contains("PooledClient"));
    }

    #[tokio::test]
    async fn raw_name_download_sets_host_and_reconnects_after_close() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut data = Vec::new();
                let mut byte = [0; 1];
                while !data.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).unwrap();
                    data.push(byte[0]);
                }
                requests.push(String::from_utf8_lossy(&data).to_ascii_lowercase());
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            }
            requests
        });
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        for path in ["/file/bucket/first", "/file/bucket/second"] {
            let request = Request::get(format!("http://{address}{path}"))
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
        for request in server.join().unwrap() {
            assert!(
                request.contains(&format!("host: {address}\r\n")),
                "{request}"
            );
        }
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

    #[test]
    fn proxy_fixture_waits_for_delayed_child_start() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "transport::tests::migrated_stream_tests::raw_name_download_uses_configured_http_proxy",
                "--nocapture",
            ])
            .env("B2_TEST_DELAY_PROXY_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "delayed child failed: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn streaming_upload_has_no_whole_request_deadline() {
        use b2_sdk::transport::RequestBody;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (ready_send, ready_receive) = tokio::sync::oneshot::channel();
        let (finish_send, finish_receive) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buffer = [0; 4096];
            let _ = socket.read(&mut buffer).unwrap();
            ready_send.send(()).unwrap();
            finish_receive.recv_timeout(Duration::from_secs(5)).unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        // Keep the transfer watchdog beyond the API ceiling so this checks the response-side
        // deadline separately. At 31 seconds the silent server must still be allowed to reply.
        let transport = ReqwestTransport::builder()
            .host_policy(HostPolicy::Danger)
            .timeout_transfer(Duration::from_secs(1202))
            .build()
            .unwrap();
        let body = Box::pin(futures_util::stream::empty()) as RequestBody;
        let request = Request::post(format!("http://{address}/upload"))
            .header("content-length", "0")
            .body(body)
            .unwrap();
        let task = tokio::spawn(async move { transport.execute_upload(request).await });
        ready_receive.await.unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(31)).await;
        tokio::task::yield_now().await;
        assert!(
            !task.is_finished(),
            "the upload must not time out merely because 31 seconds elapsed"
        );
        finish_send.send(()).unwrap();
        tokio::time::resume();
        assert_eq!(task.await.unwrap().unwrap().status(), 200);
        server.join().unwrap();
    }

    #[tokio::test]
    async fn streaming_upload_silent_response_hits_api_ceiling() {
        use b2_sdk::transport::RequestBody;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (ready_send, ready_receive) = tokio::sync::oneshot::channel();
        let (finish_send, finish_receive) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buffer = [0; 4096];
            let _ = socket.read(&mut buffer).unwrap();
            ready_send.send(()).unwrap();
            finish_receive.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        let transport = ReqwestTransport::builder()
            .host_policy(HostPolicy::Danger)
            .timeout_transfer(Duration::from_secs(1202))
            .build()
            .unwrap();
        let body = Box::pin(futures_util::stream::empty()) as RequestBody;
        let request = Request::post(format!("http://{address}/upload"))
            .header("content-length", "0")
            .body(body)
            .unwrap();
        let task = tokio::spawn(async move { transport.execute_upload(request).await });
        ready_receive.await.unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(1201)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            b2_sdk::Error::from(task.await.unwrap().unwrap_err()).kind(),
            b2_sdk::ErrorKind::Timeout
        );
        finish_send.send(()).unwrap();
        tokio::time::resume();
        server.join().unwrap();
    }

    #[tokio::test]
    async fn reqwest_upload_sends_exact_length_without_chunked_encoding() {
        use b2_sdk::transport::RequestBody;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut data = Vec::new();
            let mut buffer = [0u8; 1024];
            let header_end = loop {
                let n = socket.read(&mut buffer).unwrap();
                assert!(n > 0);
                data.extend_from_slice(&buffer[..n]);
                if let Some(pos) = data.windows(4).position(|window| window == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            while data.len() - header_end < 3 {
                let n = socket.read(&mut buffer).unwrap();
                assert!(n > 0);
                data.extend_from_slice(&buffer[..n]);
            }
            let headers = String::from_utf8_lossy(&data[..header_end]).to_ascii_lowercase();
            assert!(headers.contains("content-length: 3\r\n"));
            assert!(!headers.contains("transfer-encoding: chunked"));
            assert_eq!(&data[header_end..], b"abc");
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        let chunks = vec![Ok(Bytes::from_static(b"ab")), Ok(Bytes::from_static(b"c"))];
        let body = Box::pin(futures_util::stream::iter(chunks)) as RequestBody;
        let request = Request::post(format!("http://{address}/upload"))
            .header("content-length", "3")
            .body(body)
            .unwrap();
        assert_eq!(
            transport.execute_upload(request).await.unwrap().status(),
            200
        );
        server.join().unwrap();
    }

    async fn buffered_wire_response(
        path: &str,
        content_length: Option<usize>,
        write_body: impl FnOnce(&mut TcpStream) -> std::io::Result<()> + Send + 'static,
    ) -> Result<http::Response<Bytes>, b2_sdk::transport::TransportError> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::task::spawn_blocking(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut input = [0; 4096];
            assert_ne!(socket.read(&mut input).unwrap(), 0);
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n",
                )
                .unwrap();
            if let Some(length) = content_length {
                write!(socket, "Content-Length: {length}\r\n").unwrap();
            }
            socket.write_all(b"\r\n").unwrap();
            if let Err(error) = write_body(&mut socket) {
                // The bounded reader can close the connection before EOF.
                assert!(
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                    ),
                    "server write failed: {error}"
                );
            }
        });
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        let request = Request::get(format!("http://{address}{path}"))
            .body(Bytes::new())
            .unwrap();
        let result =
            tokio::time::timeout(Duration::from_secs(15), transport.execute(request)).await;
        drop(transport);
        server.await.unwrap();
        result.expect("the buffered request must finish")
    }

    fn write_body_bytes(socket: &mut TcpStream, length: usize) -> std::io::Result<()> {
        let chunk = [b'x'; 64 * 1024];
        for remaining in (1..=length).rev().step_by(chunk.len()) {
            socket.write_all(&chunk[..remaining.min(chunk.len())])?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn response_bounds_accepts_maximum_entry_count_with_large_metadata() {
        const ENTRIES: usize = 10_000;
        const START: &str = "{\n  \"files\": [\n";
        const END: &str = "\n  ],\n  \"nextFileName\": null\n}";

        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/v4/list_file_names.json"))
                .unwrap();
        let mut entry = fixture["files"][0].clone();
        entry["fileName"] = serde_json::json!("file-00000");
        entry["fileInfo"] = serde_json::json!({"description": "x".repeat(6_930)});
        let entry = serde_json::to_string_pretty(&entry).unwrap();
        let (before_name, after_name) = entry.split_once("file-00000").unwrap();
        let length = START.len() + ENTRIES * entry.len() + (ENTRIES - 1) * 2 + END.len();
        assert!((70_000_000..80_000_000).contains(&length));
        let before_name = before_name.to_owned();
        let after_name = after_name.to_owned();
        let response = buffered_wire_response(
            "/b2api/v4/b2_list_file_names",
            Some(length),
            move |socket| {
                let mut writer = std::io::BufWriter::new(socket);
                writer.write_all(START.as_bytes())?;
                for index in 0..ENTRIES {
                    if index != 0 {
                        writer.write_all(b",\n")?;
                    }
                    write!(writer, "{before_name}file-{index:05}{after_name}")?;
                }
                writer.write_all(END.as_bytes())?;
                writer.flush()
            },
        )
        .await
        .expect("a maximum-entry listing page must fit");
        assert_eq!(response.body().len(), length);
        assert!(response.body().ends_with(END.as_bytes()));
    }

    #[tokio::test]
    async fn response_bounds_over_ceiling_is_not_retried() {
        use b2_sdk::retry::{self, CallClass, Idempotency, RetryPolicy, TokioSleeper};
        use std::future::ready;

        const LENGTH: usize = 256 * 1024 * 1024 + 1;
        let error = buffered_wire_response("/b2api/v4/b2_list_file_names", None, |socket| {
            write_body_bytes(socket, LENGTH)
        })
        .await
        .expect_err("the oversized response was accepted");
        assert!(error.to_string().contains("response is too large"));

        let policy = RetryPolicy {
            base: Duration::ZERO,
            ..RetryPolicy::default()
        };
        let mut api_attempts = 0;
        let api_error = retry::run(
            &policy,
            &TokioSleeper,
            CallClass::Api,
            Idempotency::Idempotent,
            0,
            |_| {
                api_attempts += 1;
                ready(Err::<(), _>(b2_sdk::Error::from(error.clone())))
            },
        )
        .await
        .unwrap_err();
        assert_eq!(api_attempts, 1, "a permanent body rejection was retried");
        assert!(!api_error.is_retryable());

        #[cfg(feature = "unstable-data-plane")]
        {
            let mut url_fetches = 0;
            let mut upload_attempts = 0;
            retry::run_upload(
                &policy,
                &TokioSleeper,
                0,
                || {
                    url_fetches += 1;
                    ready(Ok(()))
                },
                |(), _| {
                    upload_attempts += 1;
                    ready(Err::<(), _>(b2_sdk::Error::from(error.clone())))
                },
            )
            .await
            .unwrap_err();
            assert_eq!(upload_attempts, 1);
            assert_eq!(url_fetches, 1, "a permanent body rejection renewed the URL");
        }
    }

    #[tokio::test]
    async fn response_bounds_oversized_name_response_without_length_returns_error() {
        let error = buffered_wire_response("/file/bucket/name", None, |socket| {
            write_body_bytes(socket, 8 * 1024 * 1024 + 1)
        })
        .await
        .expect_err("the oversized name response was accepted");
        assert!(error.to_string().contains("response is too large"));
    }

    #[tokio::test]
    async fn response_bounds_rejects_an_over_ceiling_advertised_length() {
        let error = buffered_wire_response(
            "/b2api/v4/b2_list_file_names",
            Some(256 * 1024 * 1024 + 1),
            |_| Ok(()),
        )
        .await
        .expect_err("the oversized advertised length was accepted");
        assert!(
            error.to_string().contains("response is too large"),
            "{error}"
        );
        assert!(!b2_sdk::Error::from(error).is_retryable());
    }

    #[tokio::test]
    async fn truncated_buffered_responses_are_classified_as_unknown_outcomes() {
        for path in ["/b2api/v4/example?token=wire-canary", "/file/test/object"] {
            let error = buffered_wire_response(path, Some(16), |socket| socket.write_all(b"short"))
                .await
                .unwrap_err();
            assert!(!format!("{error:?} {error}").contains("wire-canary"));
            let error = b2_sdk::Error::from(error);
            assert_eq!(error.kind(), b2_sdk::ErrorKind::Timeout);
        }
    }

    #[tokio::test]
    async fn response_bounds_accepts_the_exact_advertised_ceiling() {
        let error = buffered_wire_response(
            "/b2api/v4/b2_list_file_names",
            Some(256 * 1024 * 1024),
            |socket| socket.write_all(b"short"),
        )
        .await
        .expect_err("the response ended before the advertised length");
        assert_eq!(
            b2_sdk::Error::from(error).kind(),
            b2_sdk::ErrorKind::Timeout
        );
    }

    #[tokio::test]
    async fn invalid_endpoint_is_rejected_by_both_streaming_entry_points() {
        use b2_sdk::transport::RequestBody;
        let transport = ReqwestTransport::new(HostPolicy::Strict).unwrap();
        let request = Request::get("/relative").body(Bytes::new()).unwrap();
        let download = transport
            .execute_stream(request)
            .await
            .err()
            .expect("relative URL rejected");
        assert!(download.to_string().contains("invalid request host"));
        let body: RequestBody = Box::pin(futures_util::stream::empty());
        let request = Request::post("/relative").body(body).unwrap();
        let upload = transport.execute_upload(request).await.unwrap_err();
        assert!(upload.to_string().contains("invalid upload host"));
    }

    #[tokio::test]
    async fn upload_with_truncated_success_response_has_unknown_outcome() {
        use b2_sdk::transport::RequestBody;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::task::spawn_blocking(move || {
            serve_one(
                listener,
                b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\nshort",
            )
        });
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        let body: RequestBody = Box::pin(futures_util::stream::empty());
        let request = Request::post(format!("http://{address}/upload"))
            .header("content-length", "0")
            .body(body)
            .unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), transport.execute_upload(request))
            .await
            .unwrap()
            .unwrap_err();
        let request = server.await.unwrap().unwrap();
        assert!(request.starts_with("POST /upload HTTP/1.1"));
        assert_eq!(
            b2_sdk::Error::from(error).kind(),
            b2_sdk::ErrorKind::Timeout
        );
    }
}
