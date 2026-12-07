#![cfg(not(feature = "unstable-data-plane"))]
#[test]
fn data_plane_is_unavailable_without_opt_in() {
    trybuild::TestCases::new().compile_fail("tests/ui/unstable_data_plane.rs");
}

#[test]
fn data_plane_details_are_unavailable_without_opt_in() {
    trybuild::TestCases::new().compile_fail("tests/ui/data_plane_details.rs");
}
