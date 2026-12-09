//! Upload, read, and delete one version in an existing bucket.
#[cfg(feature = "unstable-data-plane")]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use b2_sdk::files::download::DownloadOptions;
    use b2_sdk::{Client, ClientOptions, UploadOptions};
    use bytes::Bytes;
    use tokio::io::AsyncReadExt;

    let id = std::env::var("B2_APPLICATION_KEY_ID")?;
    let key = std::env::var("B2_APPLICATION_KEY")?;
    let bucket_name = std::env::var("B2_BUCKET_NAME")?;
    let client = Client::new(id, key, ClientOptions::new()).await?;
    let bucket = client.buckets().get(&bucket_name).await?;
    let name = format!(
        "rust-sdk-guide/{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    );
    let files = client.files();
    let uploaded = files
        .upload(
            &bucket.bucket_id,
            &name,
            Bytes::from_static(b"Hello from B2!\n"),
            UploadOptions::default(),
        )
        .await?;
    let version = uploaded.into_version();
    let transfer: Result<(), Box<dyn std::error::Error>> = async {
        let mut reader = files
            .download_by_id(&version.file_id, DownloadOptions::default())
            .await?;
        let mut contents = Vec::new();
        reader.read_to_end(&mut contents).await?;
        if contents != b"Hello from B2!\n" {
            return Err("downloaded bytes differ".into());
        }
        println!(
            "Read {} bytes; verification: {:?}",
            contents.len(),
            reader.verification()
        );
        Ok(())
    }
    .await;
    let cleanup = files
        .delete_version(&version.file_id, &name, Default::default())
        .await;
    if let Err(error) = &cleanup {
        eprintln!("Could not delete example version {name}: {error}");
    }
    transfer?;
    cleanup?;
    Ok(())
}

#[cfg(not(feature = "unstable-data-plane"))]
fn main() {
    eprintln!("Enable the unstable-data-plane feature to run this example.");
}
