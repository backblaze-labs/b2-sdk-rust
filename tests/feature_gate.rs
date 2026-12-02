#![cfg(not(feature = "unstable-data-plane"))]
#[test]
fn data_plane_is_unavailable_without_opt_in() {
    trybuild::TestCases::new().compile_fail("tests/ui/unstable_data_plane.rs");
}
