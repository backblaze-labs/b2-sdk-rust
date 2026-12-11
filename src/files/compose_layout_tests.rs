#[cfg(feature = "simulator")]
#[tokio::test]
async fn compose_disarms_cleanup_guard_on_success_and_explicit_error() {
    use std::sync::Arc;
    let sim = crate::transport::Simulator::new();
    let bucket = sim.seed("compose-guard-observation");
    let client = crate::Client::new(
        "id",
        "simulator-key",
        crate::ClientOptions::new()
            .with_transport(Arc::new(sim))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    *super::TEST_GUARD_DROP.lock().unwrap() = Some(("guard-success".into(), send.clone()));
    let parts = vec![
        super::ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        super::ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    client
        .files()
        .compose(
            &bucket,
            "guard-success",
            parts,
            super::ComposeOptions::default(),
        )
        .await
        .unwrap();
    assert!(
        !receive.try_recv().expect("success guard was not dropped"),
        "success guard remained armed"
    );
    *super::TEST_GUARD_DROP.lock().unwrap() = Some(("guard-error".into(), send));
    let parts = vec![
        super::ComposePart::upload(Box::new(std::io::Cursor::new(vec![1])), 5_000_000),
        super::ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    client
        .files()
        .compose(
            &bucket,
            "guard-error",
            parts,
            super::ComposeOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(
        !receive.try_recv().expect("error guard was not dropped"),
        "error guard remained armed"
    );
    *super::TEST_GUARD_DROP.lock().unwrap() = None;
}
#[test]
fn compose_part_count_bounds() {
    let part =
        || super::ComposePart::upload(Box::new(std::io::Cursor::new(Vec::<u8>::new())), 5_000_000);
    assert!(super::validate_layout(&[part()]).is_err());
    assert!(super::validate_layout(&[part(), part()]).is_ok());
    assert!(super::validate_layout(&(0..10_000).map(|_| part()).collect::<Vec<_>>()).is_ok());
    assert!(super::validate_layout(&(0..10_001).map(|_| part()).collect::<Vec<_>>()).is_err());
}
#[test]
fn compose_part_size_bounds() {
    let upload =
        |n| super::ComposePart::upload(Box::new(std::io::Cursor::new(Vec::<u8>::new())), n);
    assert!(super::validate_layout(&[upload(5_000_000), upload(1)]).is_ok());
    assert!(super::validate_layout(&[upload(5_000_000_000), upload(5_000_000_000)]).is_ok());
    assert!(super::validate_layout(&[upload(4_999_999), upload(1)]).is_err());
    assert!(super::validate_layout(&[upload(5_000_000), upload(0)]).is_err());
    assert!(super::validate_layout(&[upload(5_000_000), upload(5_000_000_001)]).is_err());
}
#[test]
fn compose_final_unknown_copy_allowed() {
    let id = crate::types::FileId::new("source").unwrap();
    let upload =
        || super::ComposePart::upload(Box::new(std::io::Cursor::new(Vec::<u8>::new())), 5_000_000);
    assert!(
        super::validate_layout(&[upload(), super::ComposePart::copy(id.clone(), None)]).is_ok()
    );
    assert!(super::validate_layout(&[super::ComposePart::copy(id, None), upload()]).is_err());
}
#[test]
fn copied_range_nonzero_start_and_size_boundaries() {
    let id = crate::types::FileId::new("source").unwrap();
    let upload = || super::ComposePart::upload(Box::new(std::io::Cursor::new(Vec::<u8>::new())), 1);
    let valid = |start, end| {
        super::validate_layout(&[
            super::ComposePart::copy(
                id.clone(),
                Some(crate::files::copy::CopyRange::new(start, end).unwrap()),
            ),
            upload(),
        ])
        .is_ok()
    };
    assert!(!valid(5_000_000, 9_999_998));
    assert!(valid(5_000_000, 9_999_999));
    assert!(valid(5_000_000, 5_004_999_999));
    assert!(!valid(5_000_000, 5_005_000_000));
    assert!(valid(i64::MAX as u64 - 4_999_999, i64::MAX as u64));
    assert!(!valid(i64::MAX as u64 - 4_999_998, i64::MAX as u64 + 1));
}
#[test]
fn compose_total_bound_checked_overflow() {
    assert_eq!(
        super::checked_total(9_999_999_999_999, 1).unwrap(),
        10_000_000_000_000
    );
    assert_eq!(
        super::checked_total(10_000_000_000_000, 0).unwrap(),
        10_000_000_000_000
    );
    assert!(super::checked_total(10_000_000_000_000, 1).is_err());
    assert!(super::checked_total(u64::MAX, u64::MAX).is_err());
}
