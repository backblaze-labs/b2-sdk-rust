//! Compiled companion functions for the usage guide; these are not run by `main`.
#![allow(dead_code)]

#[cfg(feature = "unstable-data-plane")]
mod workflows {
    use b2_sdk::types::{BucketId, FileId};
    use b2_sdk::{Client, Error, UploadFile, UploadOptions};
    use std::path::Path;

    // BEGIN buckets
    async fn buckets(client: &Client, name: &str) -> Result<(), Error> {
        let bucket = client.buckets().get(name).await?;
        println!("Bucket {}: {}", bucket.bucket_name, bucket.bucket_id);
        Ok(())
    }
    // END buckets

    // BEGIN upload
    async fn upload(
        client: &Client,
        bucket: &BucketId,
        path: &Path,
        name: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let source = UploadFile::open(path).await?;
        let options = UploadOptions::default()
            .with_part_size(10_000_000)
            .with_concurrency(2)
            .with_resume(true);
        let result = client.files().upload(bucket, name, source, options).await?;
        println!(
            "Whole-file verification: {:?}",
            result.whole_file_verification()
        );
        Ok(())
    }
    // END upload

    // BEGIN download
    async fn download(client: &Client, id: &FileId) -> Result<(), Box<dyn std::error::Error>> {
        use b2_sdk::files::download::DownloadOptions;
        use tokio::io::AsyncReadExt;
        let options =
            DownloadOptions::default().with_progress(|done, total| println!("{done} / {total:?}"));
        let mut reader = client.files().download_by_id(id, options).await?;
        let mut body = Vec::new();
        reader.read_to_end(&mut body).await?;
        println!(
            "Read {} bytes; verification: {:?}",
            body.len(),
            reader.verification()
        );
        Ok(())
    }
    // END download

    // BEGIN listing
    async fn list(client: &Client, bucket: &BucketId) -> Result<(), Error> {
        use b2_sdk::files::{FileEntry, ListOptions};
        use futures_util::StreamExt;
        let stream = client.files().list_names(
            bucket,
            ListOptions::default()
                .with_prefix("docs/")
                .with_page_size(100),
        )?;
        futures_util::pin_mut!(stream);
        while let Some(entry) = stream.next().await {
            match entry? {
                FileEntry::File(file) => println!("{}", file.file_name),
                FileEntry::Folder(name) => println!("folder: {name}"),
                _ => {}
            }
        }
        Ok(())
    }
    // END listing

    // BEGIN copy
    async fn copy(
        client: &Client,
        source: &FileId,
        bucket: &BucketId,
        name: &str,
    ) -> Result<(), Error> {
        use b2_sdk::files::copy::CopyOptions;
        let version = client
            .files()
            .copy(source, bucket, name, CopyOptions::default())
            .await?;
        println!("Copied version {}", version.file_id);
        Ok(())
    }
    // END copy

    // BEGIN compose
    async fn compose(
        client: &Client,
        source: FileId,
        bucket: &BucketId,
        name: &str,
    ) -> Result<(), Error> {
        use b2_sdk::files::compose::{ComposeOptions, ComposePart};
        use b2_sdk::files::copy::CopyRange;
        let parts = vec![
            ComposePart::copy(source.clone(), Some(CopyRange::new(0, 4_999_999)?)),
            ComposePart::copy(source, None),
        ];
        let version = client
            .files()
            .compose(bucket, name, parts, ComposeOptions::default())
            .await?;
        println!("Composed version {}", version.file_id);
        Ok(())
    }
    // END compose

    // BEGIN sync
    async fn plan_sync(
        client: &Client,
        bucket: &BucketId,
        root: &Path,
    ) -> Result<(), b2_sdk::sync::SyncError> {
        use b2_sdk::sync::{Comparator, SyncOptions, sync};
        let options = SyncOptions::default()
            .with_compare(Comparator::Sha1)
            .with_dry_run(true);
        let result = sync(client, bucket, "backup/", root, options).await?;
        println!(
            "Would upload {} files; skip {}",
            result.uploaded().len(),
            result.skipped().len()
        );
        Ok(())
    }
    // END sync

    // BEGIN keys
    async fn list_keys(client: &Client) -> Result<(), Error> {
        use futures_util::StreamExt;
        let stream = client.keys().list(None)?;
        futures_util::pin_mut!(stream);
        while let Some(key) = stream.next().await {
            let key = key?;
            println!("{}: {:?}", key.key_name, key.capabilities);
        }
        Ok(())
    }
    // END keys

    // BEGIN encryption
    async fn encrypted_upload(
        client: &Client,
        bucket: &BucketId,
        key: [u8; 32],
    ) -> Result<(), Error> {
        use b2_sdk::encryption::SseCustomerKey;
        use bytes::Bytes;
        let options = UploadOptions::default().with_customer_key(SseCustomerKey::new(key));
        client
            .files()
            .upload(
                bucket,
                "private.txt",
                Bytes::from_static(b"private"),
                options,
            )
            .await?;
        Ok(())
    }
    // END encryption

    // BEGIN webhook
    fn webhook(
        body: &[u8],
        signature: &str,
        secret: Vec<u8>,
    ) -> Result<usize, b2_sdk::notifications::WebhookError> {
        use b2_sdk::notifications::{WebhookSecret, verify_and_parse};
        let events = verify_and_parse(body, signature, &WebhookSecret::new(secret))?;
        Ok(events.len())
    }
    // END webhook

    // BEGIN token
    async fn token(client: &Client, bucket: &BucketId) -> Result<(), Error> {
        use std::time::Duration;
        let token = client
            .urls()
            .auth_token(bucket, "public/", Duration::from_secs(3600))
            .await?;
        // Send token.expose() only to the intended recipient over a secure channel.
        let _ = token;
        Ok(())
    }
    // END token

    // BEGIN session
    async fn session(id: String, key: String, path: &Path) -> Result<Client, Error> {
        use b2_sdk::{ClientOptions, FileSessionStore};
        use std::sync::Arc;
        let options =
            ClientOptions::new().with_session_store(Arc::new(FileSessionStore::new(path)));
        Client::new(id, key, options).await
    }
    // END session
}

fn main() {
    println!("Companion functions compile; see docs/usage-guide.md before using them.");
}
