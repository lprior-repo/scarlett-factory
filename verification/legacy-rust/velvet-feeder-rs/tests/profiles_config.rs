use std::process::Command;

#[test]
fn explicit_empty_fleet_config_fails_closed_before_factory_access() -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .args(["feed", "--once"])
        .env("SCARLETT_FLEET_CONFIG", "")
        .env("FACTORY_URL", "http://127.0.0.1:1")
        .output()?;

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr)?;
    assert!(stderr.contains("SCARLETT_FLEET_CONFIG must not be empty"));
    assert!(!stderr.contains("Connection refused"));
    Ok(())
}
