#[test]
fn r1_ids_do_not_convert_implicitly() {
    trybuild::TestCases::new().compile_fail("tests/ui/*.rs");
}
