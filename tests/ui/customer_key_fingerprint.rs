use b2_sdk::files::EncryptionMetadata;

fn fingerprint(metadata: EncryptionMetadata) {
    let _ = metadata.customer_key_md5;
}

fn main() {}
