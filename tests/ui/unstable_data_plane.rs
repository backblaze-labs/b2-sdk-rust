use b2_sdk::{Client, files, keys, urls};
fn access(client: &Client) {
    let _ = client.files();
    let _ = client.keys();
    let _ = client.urls();
    let _ = std::mem::size_of::<(files::FilesClient, keys::KeysClient, urls::UrlClient)>();
}
fn main() {}
