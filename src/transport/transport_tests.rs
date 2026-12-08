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
