#![cfg(not(feature = "unstable-data-plane"))]
#[test]
fn data_plane_is_unavailable_without_opt_in() {
    trybuild::TestCases::new().compile_fail("tests/ui/unstable_data_plane.rs");
}

#[test]
fn data_plane_details_are_unavailable_without_opt_in() {
    trybuild::TestCases::new().compile_fail("tests/ui/data_plane_details.rs");
}

#[test]
fn production_build_cannot_enable_any_host_override() {
    use std::process::Command;

    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir(project.path().join("src")).unwrap();
    let sdk = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
    std::fs::write(
        project.path().join("Cargo.toml"),
        format!(
            "[package]\nname = \"host-override-compile-check\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[dependencies]\nb2-sdk = {{ path = \"{sdk}\", default-features = false }}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        project.path().join("src/main.rs"),
        "fn main() { let _ = b2_sdk::ClientOptions::new().with_danger_accept_any_host(); let _ = b2_sdk::transport::host::HostPolicy::Danger; }",
    )
    .unwrap();
    let output = Command::new("cargo")
        .args(["check", "--release", "--offline", "--quiet"])
        .current_dir(project.path())
        .env("CARGO_TARGET_DIR", project.path().join("target"))
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "release build unexpectedly exposes override"
    );
    assert!(
        errors.contains("no method named `with_danger_accept_any_host`"),
        "{errors}"
    );
    assert!(
        errors.contains("no variant, associated function, or constant named `Danger`"),
        "{errors}"
    );
}
