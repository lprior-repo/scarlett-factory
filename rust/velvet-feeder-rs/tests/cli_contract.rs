use std::process::Command;

#[test]
fn invalid_command_keeps_typescript_usage_and_exit_code() -> Result<(), Box<dyn std::error::Error>>
{
    let output = Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .arg("not-a-command")
        .output()?;

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr)?,
        "usage: node scripts/velvet-factory.ts feed [--once]\n"
    );
    Ok(())
}
