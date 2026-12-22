use std::process::Command;

const BUILD_MODE: &str = "scarlett-build-mode:native-only";

#[test]
fn standalone_build_mode_keeps_the_native_marker() -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_dev"))
        .env_clear()
        .arg("--build-mode")
        .output()?;

    assert!(output.status.success(), "{output:?}");
    assert_eq!(std::str::from_utf8(&output.stdout)?.trim_end(), BUILD_MODE);
    assert!(output.stderr.is_empty(), "{output:?}");
    Ok(())
}

#[test]
fn build_mode_cannot_hide_misplaced_health_only() -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_dev"))
        .env_clear()
        .args(["--build-mode", "--health-only", "4112"])
        .output()?;

    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        std::str::from_utf8(&output.stderr)?.contains("--health-only must be the first argument"),
        "{output:?}"
    );
    Ok(())
}
