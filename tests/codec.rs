use b2_sdk::codec::{decode_file_name, decode_info, encode_file_name, encode_info};
use proptest::prelude::*;

#[test]
fn r5_named_vectors() {
    assert_eq!(encode_file_name("a b/ü.txt").unwrap(), "a%20b/%C3%BC.txt");
    assert_eq!(
        encode_file_name("dir/a%b+c#d?e.txt").unwrap(),
        "dir/a%25b%2Bc%23d%3Fe.txt"
    );
    assert_eq!(
        decode_file_name("dir/a%25b%2Bc%23d%3Fe.txt").unwrap(),
        "dir/a%b+c#d?e.txt"
    );
}

#[test]
fn r5_info_encodes_slash_and_unreserved_stay() {
    assert_eq!(encode_info("a/b c~-_."), "a%2Fb%20c~-_.");
    assert_eq!(decode_info("a%2fb%2Fc").unwrap(), "a/b/c");
}

#[test]
fn r5_decode_maps_plus_to_space_and_accepts_either_case() {
    assert_eq!(decode_file_name("a+b%c3%bc").unwrap(), "a bü");
}

#[test]
fn decoder_finishes_each_kind_of_input_byte() {
    // Each branch must consume input, including at offset zero.
    for (wire, decoded) in [("+", " "), ("a", "a"), ("%61", "a")] {
        assert_eq!(decode_info(wire).unwrap(), decoded);
    }
}

#[test]
fn r6_length_boundary() {
    assert!(encode_file_name(&"a".repeat(1024)).is_ok());
    assert!(matches!(
        encode_file_name(&"a".repeat(1025)),
        Err(ref error) if error.kind() == b2_sdk::ErrorKind::InvalidConfig
    ));
    // Decoded length counts, not encoded length: 1,024 'a' as %61 is fine, 1,025 is not.
    assert!(decode_file_name(&"%61".repeat(1024)).is_ok());
    assert!(matches!(
        decode_file_name(&"%61".repeat(1025)),
        Err(ref error) if error.kind() == b2_sdk::ErrorKind::InvalidConfig
    ));
    // Multibyte: 512 two-byte chars is exactly 1,024 bytes.
    assert!(encode_file_name(&"ü".repeat(512)).is_ok());
    assert!(encode_file_name(&"ü".repeat(513)).is_err());
}

#[test]
fn r6_empty_and_malformed() {
    assert!(matches!(
        encode_file_name(""),
        Err(ref error) if error.kind() == b2_sdk::ErrorKind::InvalidConfig
    ));
    assert!(matches!(
        decode_file_name(""),
        Err(ref error) if error.kind() == b2_sdk::ErrorKind::InvalidConfig
    ));
    for bad in ["%zz", "%", "%4", "a%4", "%G1", "%FF"] {
        assert!(
            matches!(decode_file_name(bad), Err(ref error) if error.kind() == b2_sdk::ErrorKind::InvalidConfig),
            "{bad}"
        );
        assert!(decode_info(bad).is_err(), "{bad}");
    }
}

proptest! {
    #[test]
    fn r5_round_trip(name in "\\PC{1,300}") {
        prop_assume!(!name.is_empty() && name.len() <= 1024);
        let enc = encode_file_name(&name).unwrap();
        prop_assert!(!enc.contains(' ') && !enc.contains('+'));
        prop_assert!(enc.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.~/%".contains(&b)));
        prop_assert_eq!(decode_file_name(&enc).unwrap(), name);
    }

    #[test]
    fn r5_info_round_trip(s in "\\PC{0,100}") {
        let enc = encode_info(&s);
        prop_assert!(!enc.contains('/') && !enc.contains(' ') && !enc.contains('+'));
        prop_assert_eq!(decode_info(&enc).unwrap(), s);
    }

    #[test]
    fn r6_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..2000)) {
        let s = String::from_utf8_lossy(&bytes);
        let _ = decode_file_name(&s);
        let _ = decode_info(&s);
        let _ = encode_file_name(&s);
    }
}
