use b2_sdk::retry::{CallClass, RetryPolicy, run_finish, run_upload};
use b2_sdk::types::file::{FileVersion, ListFileNamesResponse};
use b2_sdk::types::upload::UploadUrlResponse;
use b2_sdk::{Error, ErrorKind};

fn check(error: &Error) {
    let _ = CallClass::Upload;
    let _ = RetryPolicy::default().upload_url_attempts;
    let _ = ErrorKind::NonReplayableUpload;
    let _ = error.is_lock_refusal();
}

fn main() {}
