use std::error::Error;
use std::fs;
use std::process::Command;

#[test]
#[ignore = "requires nightly Rust and cargo-fuzz"]
fn crashing_target_fails_the_pull_request_campaign() -> Result<(), Box<dyn Error>> {
    let repo = tempfile::tempdir()?;
    let fuzz = repo.path().join("verification/fuzz");
    fs::create_dir_all(fuzz.join("fuzz_targets"))?;
    fs::write(fuzz.join("Cargo.toml"), "[package]\nname='campaign-fixture'\nversion='0.1.0'\nedition='2021'\n[workspace]\n[package.metadata]\ncargo-fuzz=true\n[dependencies]\nlibfuzzer-sys='0.4'\n[[bin]]\nname='crashes'\npath='fuzz_targets/crashes.rs'\ntest=false\ndoc=false\nbench=false\n")?;
    fs::write(fuzz.join("fuzz_targets/crashes.rs"), "#![no_main]\nuse libfuzzer_sys::fuzz_target;\nfuzz_target!(|_: &[u8]| { panic!(\"failure\") });\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
        .args(["fuzz-pr", "--repo"])
        .arg(repo.path())
        .output()?;
    assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(())
}
