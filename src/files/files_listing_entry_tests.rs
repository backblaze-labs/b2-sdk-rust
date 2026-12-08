use super::{SyncListedEntry, parse_entry, parse_sync_entry};
use serde_json::json;

#[test]
fn malformed_listing_entries_are_classified_by_their_wire_action() {
    for (entry, message) in [
        (
            json!({"fileName":"file"}),
            "file listing entry lacks action",
        ),
        (json!({"action":"folder"}), "folder lacks file name"),
        (
            json!({"action":"hide","fileName":"file"}),
            "parsing hide marker",
        ),
        (
            json!({"action":"start","fileName":"file"}),
            "parsing started file",
        ),
    ] {
        let error = parse_entry(entry).unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Serialization);
        assert!(error.to_string().contains(message), "{error}");
    }
}

#[test]
fn sync_listing_requires_an_identity_and_rejects_prefix_entries_as_files() {
    let error = parse_sync_entry(json!({"action":"upload"}))
        .err()
        .expect("name is required");
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
    assert!(
        error
            .to_string()
            .contains("file listing entry lacks file name")
    );
    let entry = parse_sync_entry(json!({"action":"folder","fileName":"folder/"})).unwrap();
    let SyncListedEntry::Unreadable { name, error } = entry else {
        panic!("folder is not a sync file")
    };
    assert_eq!(name, "folder/");
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
    assert!(
        error
            .to_string()
            .contains("unexpected entry in sync destination listing")
    );
}
