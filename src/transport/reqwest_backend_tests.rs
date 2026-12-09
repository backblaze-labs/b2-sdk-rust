use super::{CONNECT_TIMEOUT, ConnectTimeout, buffer_response_body, buffered_file_limit};
use bytes::Bytes;
use std::future::{Pending, pending};
use std::task::{Context, Poll};
use tower::Service;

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
    let mut connector = ConnectTimeout(StalledConnector(true));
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
    let mut connector = ConnectTimeout(StalledConnector(false));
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
