use lens_desktop::self_test::run_all_self_tests;

#[test]
fn desktop_self_test_suite_passes() {
    run_all_self_tests().expect("desktop self tests must pass");
}
