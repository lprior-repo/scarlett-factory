use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::tempdir;

type Checked<T = ()> = Result<T, Box<dyn Error>>;

fn gate(repo: &Path, name: &str) -> Checked<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
        .args([name, "--repo"])
        .arg(repo)
        .env("CARGO_NET_OFFLINE", "true")
        .output()?)
}

fn git(repo: &Path, args: &[&str]) -> Checked {
    let output = Command::new("git")
        .current_dir(repo)
        .env_remove("GIT_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_WORK_TREE")
        .args(args)
        .output()?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(())
}

fn library(repo: &Path) -> Checked {
    fs::create_dir(repo.join("src"))?;
    fs::write(repo.join("Cargo.toml"), "[package]\nname = 'quality-fixture'\nversion = '0.1.0'\nedition = '2024'\npublish = false\nlicense = 'MIT'\n")?;
    fs::write(repo.join("Cargo.lock"), "version = 4\n[[package]]\nname = 'quality-fixture'\nversion = '0.1.0'\n")?;
    Ok(())
}

#[test]
fn library_gate_rejects_locally_allowed_panics_but_not_test_panics() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    library(repo)?;
    let source = repo.join("src/lib.rs");
    fs::write(&source, "pub fn keep(value: Option<u8>) -> Option<u8> { value }\n#[test] fn test_only() { panic!(\"fixture\"); }\n")?;
    let clean = gate(repo, "library-panics")?;
    assert!(clean.status.success(), "{}", String::from_utf8_lossy(&clean.stderr));
    fs::write(&source, "#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]\npub fn unwrap(value: Option<u8>) -> u8 { value.unwrap() }\npub fn expect(value: Option<u8>) -> u8 { value.expect(\"value\") }\npub fn panic() { panic!(\"production\"); }\n")?;
    let rejected = gate(repo, "library-panics")?;
    assert_eq!(rejected.status.code(), Some(1));
    let errors = String::from_utf8(rejected.stderr)?;
    for lint in ["clippy::panic", "clippy::unwrap_used", "clippy::expect_used"] {
        assert!(errors.contains(lint), "{errors}");
    }
    Ok(())
}

#[test]
#[ignore = "requires cargo-semver-checks"]
fn compatibility_gate_detects_removed_public_items_in_private_packages() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    library(repo)?;
    let source = repo.join("src/lib.rs");
    fs::write(&source, "pub fn established() -> bool { true }")?;
    git(repo, &["init", "-q"])?;
    git(repo, &["add", "."])?;
    git(repo, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "Baseline"])?;
    git(repo, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
    fs::write(&source, "pub fn established() -> bool { false }\npub fn extra() -> bool { true }")?;
    let compatible = gate(repo, "public-api")?;
    assert!(compatible.status.success(), "{}", String::from_utf8_lossy(&compatible.stderr));
    fs::write(&source, "pub fn extra() -> bool { true }")?;
    let incompatible = gate(repo, "public-api")?;
    assert_eq!(incompatible.status.code(), Some(1));
    assert!(String::from_utf8(incompatible.stderr)?.contains("function_missing"));
    Ok(())
}

#[test]
#[ignore = "requires cargo-deny"]
fn dependency_policy_rejects_an_unapproved_dependency_license() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    library(repo)?;
    fs::write(repo.join("src/lib.rs"), "pub fn fixture() {}")?;
    fs::create_dir_all(repo.join("vendor/leaf/src"))?;
    fs::write(repo.join("vendor/leaf/src/lib.rs"), "pub fn leaf() {}")?;
    let leaf = repo.join("vendor/leaf/Cargo.toml");
    let manifest = |license: &str| format!("[package]\nname = 'leaf'\nversion = '1.0.0'\nedition = '2024'\nlicense = '{license}'\n");
    fs::write(repo.join("Cargo.toml"), "[package]\nname = 'quality-fixture'\nversion = '0.1.0'\nedition = '2024'\nlicense = 'MIT'\n[dependencies]\nleaf = {path = 'vendor/leaf', version = '1'}\n")?;
    fs::write(repo.join("Cargo.lock"), "version = 4\n[[package]]\nname = 'leaf'\nversion = '1.0.0'\n[[package]]\nname = 'quality-fixture'\nversion = '0.1.0'\ndependencies = ['leaf']\n")?;
    fs::write(repo.join("deny.toml"), include_str!("../../../deny.toml"))?;
    let check = || Command::new("cargo").current_dir(repo).args(["deny", "--offline", "--locked", "check", "licenses"]).output();
    fs::write(&leaf, manifest("MIT"))?;
    let allowed = check()?;
    assert!(allowed.status.success(), "{}", String::from_utf8_lossy(&allowed.stderr));
    fs::write(&leaf, manifest("GPL-3.0-only"))?;
    let denied = check()?;
    assert!(!denied.status.success());
    let errors = String::from_utf8(denied.stderr)?;
    assert!(errors.contains("rejected") && errors.contains("GPL-3.0-only"), "{errors}");
    Ok(())
}
