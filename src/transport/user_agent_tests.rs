use super::{base, build};

#[test]
fn base_has_expected_shape() {
    let ua = base();
    assert!(ua.starts_with(&format!("b2-sdk/{} (rust/", env!("CARGO_PKG_VERSION"))));
    assert!(ua.contains(&format!(
        "; {}/{})",
        std::env::consts::OS,
        std::env::consts::ARCH
    )));
}

#[test]
fn appends_valid_suffix() {
    let ua = build(Some("myapp/2.1")).unwrap();
    assert!(ua.ends_with(" myapp/2.1"));
    assert!(ua.starts_with("b2-sdk/"));
}

#[test]
fn rejects_crlf_suffix() {
    let err = build(Some("app/1.0\r\nX-Evil: 1")).unwrap_err();
    assert_eq!(err.kind(), crate::error::ErrorKind::InvalidConfig);
}

#[test]
fn empty_or_absent_suffix_is_base() {
    assert_eq!(build(None).unwrap(), base());
    assert_eq!(build(Some("")).unwrap(), base());
}
