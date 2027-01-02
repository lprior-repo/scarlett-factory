use std::error::Error;
use std::fs;
use std::process::Command;

#[test]
fn loom_dependency_requires_an_integration_model() -> Result<(), Box<dyn Error>> {
    let repo = tempfile::tempdir()?;
    fs::write(repo.path().join("Cargo.toml"), "[package]\nname='loom-fixture'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nloom={path='loom'}\n[workspace]\n")?;
    fs::create_dir(repo.path().join("src"))?;
    fs::write(repo.path().join("src/lib.rs"), "pub fn value() -> u8 { 1 }\n")?;
    fs::create_dir_all(repo.path().join("loom/src"))?;
    fs::write(repo.path().join("loom/Cargo.toml"), "[package]\nname='loom'\nversion='0.1.0'\nedition='2024'\n")?;
    fs::write(repo.path().join("loom/src/lib.rs"), "")?;
    fs::write(repo.path().join("Cargo.lock"), "version = 4\n\n[[package]]\nname = 'loom'\nversion = '0.1.0'\n\n[[package]]\nname = 'loom-fixture'\nversion = '0.1.0'\ndependencies = [\n 'loom',\n]\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
        .args(["loom-evidence", "--repo"]).arg(repo.path()).output()?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("needs bounded Loom integration tests"));
    Ok(())
}
