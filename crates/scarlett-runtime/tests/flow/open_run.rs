use std::process::Command;

#[test]
fn open_run_prints_encoded_browser_route() {
    let output = Command::new(env!("CARGO_BIN_EXE_scarlett-flow"))
        .args(["open-run", "--base-url", "https://example.test", "--project", "project one", "--run", "run/7", "--print"])
        .output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "https://example.test/dioxus/factories/project%20one/runs/run%2F7");
}
