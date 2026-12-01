use b2_sdk::keys::Key;

fn cannot_read_secret(key: Key) {
    let _ = key.application_key;
}

fn main() {}
