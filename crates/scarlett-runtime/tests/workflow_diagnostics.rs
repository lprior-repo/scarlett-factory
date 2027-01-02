use scarlett_runtime::flow::owner::preview_with_diagnostics;

#[test]
fn preview_reports_source_validation_detail_and_location() {
    let error = match preview_with_diagnostics("nodes: []\n") {
        Ok(_) => panic!("invalid definition was accepted"),
        Err(error) => error,
    };
    let message = error.browser_message();
    assert!(message.starts_with("nodes must be a mapping at line "));
    assert!(message.contains(", column "));
    assert!(preview_with_diagnostics("nodes: {done: {step: noop, config: {}}}\n").is_ok());
}

#[test]
fn preview_reports_malformed_source_with_location() {
    let error = match preview_with_diagnostics("nodes: [\n") {
        Ok(_) => panic!("malformed source was accepted"),
        Err(error) => error,
    };
    let message = error.browser_message();
    assert!(message.starts_with("invalid workflow YAML at line "), "{message}");
    assert!(message.contains(", column "), "{message}");
}
