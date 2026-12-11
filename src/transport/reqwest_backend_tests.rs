use super::{
    CONNECT_TIMEOUT, ConnectTimeout, POOL_IDLE_TIMEOUT, buffer_response_body, buffered_file_limit,
    pooled_sender_is_fresh,
};
use bytes::Bytes;
use std::future::{Pending, pending};
use std::task::{Context, Poll};
use tower::Service;

#[test]
fn pooled_sender_expires_at_exact_idle_deadline() {
    let now = tokio::time::Instant::now();
    let idle_since = now - POOL_IDLE_TIMEOUT;
    assert!(!pooled_sender_is_fresh(idle_since, now));
    assert!(pooled_sender_is_fresh(
        idle_since + std::time::Duration::from_nanos(1),
        now
    ));
}

#[tokio::test]
async fn raw_pool_janitor_releases_expired_connections() {
    use crate::transport::{HostPolicy, HttpTransport};
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        let _ = stopped.await;
    });
    let transport = super::ReqwestTransport::builder()
        .host_policy(HostPolicy::Danger)
        .build()
        .unwrap();
    let request = http::Request::get(format!("http://{address}/file/bucket/name"))
        .body(Bytes::new())
        .unwrap();
    let mut body = transport.execute_stream(request).await.unwrap().into_body();
    while let Some(chunk) = body.next().await {
        chunk.unwrap();
    }
    {
        let pool = transport.raw_path_client.senders.lock().unwrap();
        assert_eq!(pool.entries.values().map(Vec::len).sum::<usize>(), 1);
        assert!(pool.janitor_running);
    }
    // Let the spawned janitor register its sleep before advancing the paused clock.
    tokio::task::yield_now().await;
    tokio::time::pause();
    tokio::time::advance(POOL_IDLE_TIMEOUT / 2).await;
    {
        // Simulate a later return of this still-open sender while the janitor is active.
        let mut pool = transport.raw_path_client.senders.lock().unwrap();
        pool.entries.values_mut().next().unwrap()[0].idle_since = tokio::time::Instant::now();
    }
    // The first sweep must retain the recently returned sender.
    tokio::time::advance(POOL_IDLE_TIMEOUT / 2 + std::time::Duration::from_millis(1)).await;
    tokio::task::yield_now().await;
    {
        let pool = transport.raw_path_client.senders.lock().unwrap();
        assert_eq!(pool.entries.values().map(Vec::len).sum::<usize>(), 1);
        assert!(pool.janitor_running);
    }
    // The next sweep must remove it after its own full idle period.
    tokio::time::advance(POOL_IDLE_TIMEOUT + std::time::Duration::from_millis(1)).await;
    tokio::task::yield_now().await;
    {
        let pool = transport.raw_path_client.senders.lock().unwrap();
        assert!(
            pool.entries.is_empty(),
            "expired raw connection was retained"
        );
        assert!(!pool.janitor_running);
    }
    stop.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn raw_pool_replaces_a_closed_idle_sender() {
    use crate::transport::{HostPolicy, HttpTransport};
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (close, closed) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut first, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        assert!(first.read(&mut request).await.unwrap() > 0);
        first
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        closed.await.unwrap();
        drop(first);
        let (mut second, _) = listener.accept().await.unwrap();
        assert!(second.read(&mut request).await.unwrap() > 0);
        second
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
    });
    let transport = super::ReqwestTransport::builder()
        .host_policy(HostPolicy::Danger)
        .build()
        .unwrap();
    let request = || {
        http::Request::get(format!("http://{address}/file/bucket/name"))
            .body(Bytes::new())
            .unwrap()
    };
    let mut body = transport
        .execute_stream(request())
        .await
        .unwrap()
        .into_body();
    while let Some(chunk) = body.next().await {
        chunk.unwrap();
    }
    assert_eq!(
        transport
            .raw_path_client
            .senders
            .lock()
            .unwrap()
            .entries
            .values()
            .map(Vec::len)
            .sum::<usize>(),
        1
    );
    close.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let closed = transport
                .raw_path_client
                .senders
                .lock()
                .unwrap()
                .entries
                .values()
                .flat_map(|senders| senders.iter())
                .any(|sender| sender.sender.is_closed());
            if closed {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the idle sender must observe peer close");
    let mut body = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        transport.execute_stream(request()),
    )
    .await
    .expect("a fresh connection must be opened")
    .unwrap()
    .into_body();
    while let Some(chunk) = body.next().await {
        chunk.unwrap();
    }
    server.await.unwrap();
}

#[test]
fn transport_builder_rejects_each_zero_timeout() {
    for build in [
        super::ReqwestTransport::builder().connect_timeout(std::time::Duration::ZERO),
        super::ReqwestTransport::builder().timeout_api(std::time::Duration::ZERO),
        super::ReqwestTransport::builder().timeout_transfer(std::time::Duration::ZERO),
    ] {
        assert!(build.build().is_err());
    }
}

#[tokio::test]
async fn progressing_upload_can_outlast_api_read_ceiling() {
    use crate::transport::{HostPolicy, HttpTransport, RequestBody};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut data = Vec::new();
        let mut buffer = [0u8; 4096];
        let header_end = loop {
            let count = socket.read(&mut buffer).await.unwrap();
            data.extend_from_slice(&buffer[..count]);
            if let Some(index) = data.windows(4).position(|part| part == b"\r\n\r\n") {
                break index + 4;
            }
        };
        while data.len() - header_end < 13 {
            let count = socket.read(&mut buffer).await.unwrap();
            assert!(count > 0, "upload ended before all progress chunks");
            data.extend_from_slice(&buffer[..count]);
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
    });
    let transport = super::ReqwestTransport::builder()
        .host_policy(HostPolicy::Danger)
        // Scale the 1200s API ceiling down to milliseconds; keep ample scheduling slack
        // between body chunks while the total upload still exceeds that ceiling.
        .timeout_api(std::time::Duration::from_millis(1200))
        .timeout_transfer(std::time::Duration::from_millis(250))
        .build()
        .unwrap();
    let chunks = futures_util::stream::unfold(0u8, |n| async move {
        if n == 13 {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        Some((Ok(Bytes::from_static(b"x")), n + 1))
    });
    let body: RequestBody = Box::pin(chunks);
    let request = http::Request::post(format!("http://{address}/b2api/v4/b2_upload_part"))
        .header(http::header::CONTENT_LENGTH, "13")
        .body(body)
        .unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        transport.execute_upload(request),
    )
    .await
    .expect("the upload must finish")
    .unwrap();
    assert_eq!(response.status(), 200);
    server.await.unwrap();
}

#[tokio::test]
async fn response_consumer_pause_then_steady_chunks_does_not_count_as_idle() {
    use crate::transport::{HostPolicy, HttpTransport};
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (release, proceed) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        proceed.await.unwrap();
        for _ in 0..12 {
            socket.write_all(b"x").await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    });
    let transport = super::ReqwestTransport::builder()
        .host_policy(HostPolicy::Danger)
        .timeout_transfer(std::time::Duration::from_millis(30))
        .build()
        .unwrap();
    let request = http::Request::get(format!("http://{address}/file/bucket/name"))
        .body(Bytes::new())
        .unwrap();
    let mut body = transport.execute_stream(request).await.unwrap().into_body();
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    release.send(()).unwrap();
    let mut received = Vec::new();
    while let Some(chunk) = body.next().await {
        received.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(received, b"xxxxxxxxxxxx");
    server.await.unwrap();
}

#[tokio::test]
async fn download_body_with_steady_progress_outlasts_idle_timeout() {
    use crate::transport::{HostPolicy, HttpTransport};
    use futures_util::StreamExt;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        assert!(peer.read(&mut request).await.unwrap() > 0);
        peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        for _ in 0..12 {
            peer.write_all(b"x").await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let transport = super::ReqwestTransport::builder()
        .host_policy(HostPolicy::Danger)
        .timeout_transfer(Duration::from_millis(30))
        .build()
        .unwrap();
    let request = http::Request::get(format!("http://{address}/file/bucket/name"))
        .body(Bytes::new())
        .unwrap();
    let mut body = transport.execute_stream(request).await.unwrap().into_body();
    let mut received = Vec::new();
    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(1), body.next())
        .await
        .expect("steady download progress must keep resetting the idle deadline")
    {
        received.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(received, b"xxxxxxxxxxxx");
    server.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn timed_body_progress_resets_idle_deadline_past_total_duration() {
    use super::{TimedBody, watch_idle};
    use futures_util::StreamExt;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU64;
    use std::time::Duration;

    let epoch = tokio::time::Instant::now();
    let progress = Arc::new(AtomicU64::new(0));
    let chunks = futures_util::stream::unfold(0u8, |n| async move {
        if n == 12 {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        Some((
            Ok::<_, crate::transport::TransportError>(Bytes::from_static(b"x")),
            n + 1,
        ))
    });
    let chunks: crate::transport::ResponseBody = Box::pin(chunks);
    let timed = TimedBody::new(chunks, progress.clone(), epoch);
    let body = watch_idle(
        timed.collect::<Vec<_>>(),
        progress,
        epoch,
        Duration::from_millis(30),
        None,
    )
    .await
    .expect("each 10ms chunk must renew the 30ms idle deadline");
    assert_eq!(body.len(), 12);
    assert!(body.into_iter().all(|chunk| chunk.unwrap() == b"x"[..]));
    assert_eq!(
        tokio::time::Instant::now() - epoch,
        Duration::from_millis(120)
    );
}

#[tokio::test]
async fn raw_headers_with_byte_progress_outlast_transfer_idle_budget() {
    use crate::transport::{HostPolicy, HttpTransport};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        for byte in b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n" {
            if socket.write_all(&[*byte]).await.is_err() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    });
    let transport = super::ReqwestTransport::builder()
        .host_policy(HostPolicy::Danger)
        .timeout_transfer(std::time::Duration::from_millis(50))
        .build()
        .unwrap();
    let request = http::Request::get(format!("http://{address}/file/bucket/name"))
        .body(Bytes::new())
        .unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        transport.execute_stream(request),
    )
    .await
    .expect("the request must complete after progressive headers")
    .unwrap();
    assert_eq!(response.status(), 200);
    server.await.unwrap();
}

#[tokio::test]
async fn raw_pool_keeps_distinct_origins_on_distinct_connections() {
    use crate::transport::{HostPolicy, HttpTransport};
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let first = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first_address = first.local_addr().unwrap();
    let second_address = second.local_addr().unwrap();
    let first_server = tokio::spawn(async move {
        let (mut socket, _) = first.accept().await.unwrap();
        let mut request = [0u8; 4096];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\na")
            .await
            .unwrap();
        if let Ok(Ok(count)) = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            socket.read(&mut request),
        )
        .await
            && count > 0
        {
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx")
                .await
                .unwrap();
        }
    });
    let second_server = tokio::spawn(async move {
        let Ok(Ok((mut socket, _))) =
            tokio::time::timeout(std::time::Duration::from_millis(500), second.accept()).await
        else {
            return;
        };
        let mut request = [0u8; 4096];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nb")
            .await
            .unwrap();
    });
    let transport = super::ReqwestTransport::new(HostPolicy::Danger).unwrap();
    for (address, expected) in [(first_address, b'a'), (second_address, b'b')] {
        let request = http::Request::get(format!("http://{address}/file/bucket/name"))
            .body(Bytes::new())
            .unwrap();
        let response = transport.execute_stream(request).await.unwrap();
        let bytes: Vec<u8> = response
            .into_body()
            .map(|chunk| chunk.unwrap().to_vec())
            .collect::<Vec<_>>()
            .await
            .concat();
        assert_eq!(bytes, [expected]);
    }
    first_server.await.unwrap();
    second_server.await.unwrap();
}

#[tokio::test]
async fn api_response_header_stall_uses_configured_idle_timeout() {
    use crate::error::{Error, ErrorKind};
    use crate::transport::{HostPolicy, HttpTransport};
    use tokio::io::AsyncReadExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 4096];
        let _ = peer.read(&mut bytes).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    });
    let transport = super::ReqwestTransport::builder()
        .host_policy(HostPolicy::Danger)
        .timeout_api(std::time::Duration::from_millis(30))
        .build()
        .unwrap();
    let request = http::Request::post(format!("http://{address}/b2api/v4/b2_list_buckets"))
        .body(Bytes::from_static(b"{}"))
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        transport.execute(request),
    )
    .await
    .expect("the transport must finish before the outer test bound")
    .unwrap_err();
    assert_eq!(Error::from(result).kind(), ErrorKind::Timeout);
    server.abort();
}

#[tokio::test]
async fn raw_file_body_stall_uses_transfer_idle_timeout() {
    use crate::error::{Error, ErrorKind};
    use crate::transport::{HostPolicy, HttpTransport};
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 4096];
        let _ = peer.read(&mut bytes).await.unwrap();
        peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\na")
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    });
    let transport = super::ReqwestTransport::builder()
        .host_policy(HostPolicy::Danger)
        .timeout_transfer(std::time::Duration::from_millis(30))
        .build()
        .unwrap();
    let request = http::Request::get(format!("http://{address}/file/bucket/name"))
        .body(Bytes::new())
        .unwrap();
    let mut body = transport.execute_stream(request).await.unwrap().into_body();
    assert_eq!(
        body.next().await.unwrap().unwrap(),
        Bytes::from_static(b"a")
    );
    let item = tokio::time::timeout(std::time::Duration::from_secs(1), body.next())
        .await
        .expect("the transfer deadline must fire before the test bound")
        .unwrap()
        .unwrap_err();
    assert_eq!(Error::from(item).kind(), ErrorKind::Timeout);
    server.abort();
}

#[tokio::test]
async fn by_id_download_body_stall_uses_transfer_idle_timeout() {
    use crate::error::{Error, ErrorKind};
    use crate::transport::{HostPolicy, HttpTransport};
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 4096];
        let _ = peer.read(&mut bytes).await.unwrap();
        peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\na")
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    });
    let transport = super::ReqwestTransport::builder()
        .host_policy(HostPolicy::Danger)
        .timeout_api(std::time::Duration::from_secs(2))
        .timeout_transfer(std::time::Duration::from_millis(30))
        .build()
        .unwrap();
    let request = http::Request::get(format!("http://{address}/b2api/v4/b2_download_file_by_id"))
        .body(Bytes::new())
        .unwrap();
    let mut body = transport.execute_stream(request).await.unwrap().into_body();
    assert_eq!(
        body.next().await.unwrap().unwrap(),
        Bytes::from_static(b"a")
    );
    let item = tokio::time::timeout(std::time::Duration::from_secs(1), body.next())
        .await
        .expect("the transfer deadline must fire before the test bound")
        .unwrap()
        .unwrap_err();
    assert_eq!(Error::from(item).kind(), ErrorKind::Timeout);
    server.abort();
}

#[tokio::test]
async fn upload_write_backpressure_uses_transfer_idle_timeout() {
    use crate::error::{Error, ErrorKind};
    use crate::transport::{HostPolicy, HttpTransport, RequestBody};
    use tokio::io::AsyncReadExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut headers = [0; 4096];
        let _ = peer.read(&mut headers).await.unwrap();
        // Keep the receive window closed while the SDK attempts a large b2_upload_part body.
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    });
    let transport = super::ReqwestTransport::builder()
        .host_policy(HostPolicy::Danger)
        .timeout_api(std::time::Duration::from_secs(2))
        .timeout_transfer(std::time::Duration::from_millis(30))
        .build()
        .unwrap();
    let chunks = futures_util::stream::unfold(0u32, |n| async move {
        (n < 4096).then(|| (Ok(Bytes::from(vec![0u8; 64 * 1024])), n + 1))
    });
    let body: RequestBody = Box::pin(chunks);
    let request = http::Request::post(format!("http://{address}/b2api/v4/b2_upload_part"))
        .header(
            http::header::CONTENT_LENGTH,
            (4096u64 * 64 * 1024).to_string(),
        )
        .body(body)
        .unwrap();
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        transport.execute_upload(request),
    )
    .await
    .expect("the watchdog must cancel a backpressured send")
    .unwrap_err();
    assert_eq!(Error::from(error).kind(), ErrorKind::Timeout);
    server.abort();
}

#[tokio::test]
async fn upload_response_body_stall_uses_api_idle_timeout() {
    use crate::error::{Error, ErrorKind};
    use crate::transport::{HostPolicy, HttpTransport, RequestBody};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    for endpoint in ["b2_upload_file", "b2_upload_part"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 4096];
            assert!(peer.read(&mut bytes).await.unwrap() > 0);
            peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\na")
                .await
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        });
        let transport = super::ReqwestTransport::builder()
            .host_policy(HostPolicy::Danger)
            .timeout_api(std::time::Duration::from_millis(30))
            .timeout_transfer(std::time::Duration::from_secs(1))
            .build()
            .unwrap();
        let body: RequestBody =
            Box::pin(futures_util::stream::iter([Ok(Bytes::from_static(b"x"))]));
        let request = http::Request::post(format!("http://{address}/b2api/v4/{endpoint}"))
            .header(http::header::CONTENT_LENGTH, "1")
            .body(body)
            .unwrap();
        let error = tokio::time::timeout(
            std::time::Duration::from_millis(400),
            transport.execute_upload(request),
        )
        .await
        .expect("upload response body must have an idle deadline")
        .unwrap_err();
        assert_eq!(Error::from(error).kind(), ErrorKind::Timeout, "{endpoint}");
        server.abort();
    }
}

#[derive(Clone)]
struct StalledConnector(bool);
impl Service<http::Uri> for StalledConnector {
    type Response = ();
    type Error = std::io::Error;
    type Future = Pending<Result<(), std::io::Error>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        if self.0 {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }
    fn call(&mut self, _: http::Uri) -> Self::Future {
        pending()
    }
}

#[tokio::test(start_paused = true)]
async fn raw_connector_timeout_bounds_a_stalled_handshake() {
    let start = tokio::time::Instant::now();
    let mut connector = ConnectTimeout(StalledConnector(true), CONNECT_TIMEOUT);
    let error = connector
        .call("https://example.com".parse().unwrap())
        .await
        .unwrap_err();
    assert_eq!(start.elapsed(), CONNECT_TIMEOUT);
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::TimedOut
    );
}

#[test]
fn connect_timeout_preserves_pending_readiness() {
    let mut context = Context::from_waker(std::task::Waker::noop());
    let mut connector = ConnectTimeout(StalledConnector(false), CONNECT_TIMEOUT);
    assert!(connector.poll_ready(&mut context).is_pending());
}

#[tokio::test]
async fn response_buffer_grows_only_when_needed_and_within_limit() {
    let body = futures_util::stream::iter([
        Ok(Bytes::from_static(b"ab")),
        Ok(Bytes::from_static(b"c")),
        Ok(Bytes::from_static(b"d")),
    ]);
    let buffered = buffer_response_body(body, 5).await.unwrap();
    assert_eq!(buffered.as_ref(), b"abcd");
    assert_eq!(buffered.try_into_mut().unwrap().capacity(), 4);
}

#[tokio::test]
async fn buffered_file_enforces_advertised_length_with_margin() {
    let mut headers = http::HeaderMap::new();
    assert_eq!(buffered_file_limit(&headers), 8 * 1024 * 1024);
    headers.insert(http::header::CONTENT_LENGTH, "3".parse().unwrap());
    let limit = buffered_file_limit(&headers);
    let at_limit = Bytes::from(vec![b'x'; 3 + 8192]);
    let body = futures_util::stream::iter([Ok(at_limit.clone())]);
    assert_eq!(buffer_response_body(body, limit).await.unwrap(), at_limit);

    let body = futures_util::stream::iter([Ok(at_limit), Ok(Bytes::from_static(b"x"))]);
    let error = buffer_response_body(body, limit).await.unwrap_err();
    assert!(error.to_string().contains("response is too large"));

    headers.insert(
        http::header::CONTENT_LENGTH,
        u64::MAX.to_string().parse().unwrap(),
    );
    assert_eq!(buffered_file_limit(&headers), 64 * 1024 * 1024);
}

#[test]
fn forward_proxy_flush_propagates_backpressure_and_errors() {
    use hyper::rt::Write;
    use std::io;
    use std::pin::Pin;

    struct BufferedConnection(bool);

    impl Write for BufferedConnection {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &[u8],
        ) -> Poll<io::Result<usize>> {
            panic!("flush must not make a new write")
        }

        fn poll_flush(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            if self.0 {
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            }
            self.0 = true;
            Poll::Pending
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            panic!("flush must not shut the connection down")
        }
    }

    let mut connection = super::ForwardProxyConnection(BufferedConnection(false));
    let mut cx = Context::from_waker(std::task::Waker::noop());
    assert!(Pin::new(&mut connection).poll_flush(&mut cx).is_pending());
    let Poll::Ready(Err(error)) = Pin::new(&mut connection).poll_flush(&mut cx) else {
        panic!("the proxy must forward the underlying flush error");
    };
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn metered_io_forwards_flush_and_shutdown_errors() {
    use hyper::rt::Write;
    use std::io;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU64;

    struct FailingWriter(bool);

    impl Write for FailingWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &[u8],
        ) -> Poll<io::Result<usize>> {
            unreachable!()
        }

        fn poll_flush(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            if !self.0 {
                self.0 = true;
                return Poll::Pending;
            }
            Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()))
        }
    }

    let mut metered = super::MeteredIo {
        inner: FailingWriter(false),
        progress: Arc::new(AtomicU64::new(0)),
        epoch: tokio::time::Instant::now(),
    };
    let mut cx = Context::from_waker(std::task::Waker::noop());
    assert!(Pin::new(&mut metered).poll_flush(&mut cx).is_pending());
    let Poll::Ready(Err(error)) = Pin::new(&mut metered).poll_flush(&mut cx) else {
        panic!("flush error was not forwarded");
    };
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    let Poll::Ready(Err(error)) = Pin::new(&mut metered).poll_shutdown(&mut cx) else {
        panic!("shutdown error was not forwarded");
    };
    assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
}

#[tokio::test]
async fn forward_proxy_write_shutdown_reaches_the_peer() {
    use hyper::rt::Write;
    use hyper_rustls::MaybeHttpsStream;
    use hyper_util::rt::TokioIo;
    use std::future::poll_fn;
    use std::pin::Pin;
    use std::time::Duration;
    use tokio::io::AsyncReadExt;
    use tokio::net::{TcpListener, TcpStream};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let socket = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut peer, _) = listener.accept().await.unwrap();
    let mut connection =
        super::ForwardProxyConnection(MaybeHttpsStream::Http(TokioIo::new(socket)));
    poll_fn(|cx| Pin::new(&mut connection).poll_shutdown(cx))
        .await
        .unwrap();
    let mut bytes = [0; 1];
    let read = tokio::time::timeout(Duration::from_secs(1), peer.read(&mut bytes))
        .await
        .expect("the peer must see EOF before the proxy connection is dropped")
        .unwrap();
    assert_eq!(read, 0);
    drop(connection);
}
