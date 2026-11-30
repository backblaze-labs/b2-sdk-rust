//! Captures the `rustc` version at build time for the `User-Agent` token (R7).

use std::process::Command;

fn main() {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let version = Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        // "rustc 1.100.1 (hash date)" -> "1.100.1"
        .and_then(|s| s.split_whitespace().nth(1).map(str::to_owned))
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=B2_RUSTC_VERSION={version}");
    println!("cargo:rerun-if-changed=build.rs");
}
