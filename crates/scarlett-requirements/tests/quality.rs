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
#[ignore = "requires cargo-kani"]
fn critical_proof_stage_rejects_a_failing_harness() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    let root = repo.join("verification/kani");
    fs::create_dir_all(root.join("src"))?;
    fs::write(root.join("Cargo.toml"), "[package]\nname='proof-fixture'\nversion='0.1.0'\nedition='2021'\n[workspace]\n")?;
    fs::write(root.join("src/lib.rs"), "#[cfg_attr(any(), scarlett_critical)] pub fn critical() -> bool { false }\n#[cfg(kani)] #[kani::proof] fn obligation() { assert!(critical()); }\n")?;
    fs::write(root.join("critical.json"), "[{\"source\":\"verification/kani/src/lib.rs\",\"function\":\"critical\",\"manifest\":\"verification/kani/Cargo.toml\",\"harness\":\"obligation\"}]")?;
    let output = gate(repo, "critical-proofs")?;
    assert_eq!(output.status.code(), Some(1));
    Ok(())
}

#[test]
fn critical_proof_stage_rejects_unmapped_marked_function() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    let root = repo.join("verification/kani");
    fs::create_dir_all(root.join("src"))?;
    fs::write(root.join("src/lib.rs"), "#[cfg_attr(any(), scarlett_critical)] pub fn mapped() {}\n#[cfg_attr(any(), scarlett_critical)] pub fn uncovered() {}\n")?;
    fs::write(root.join("critical.json"), "[{\"source\":\"verification/kani/src/lib.rs\",\"function\":\"mapped\",\"manifest\":\"verification/kani/Cargo.toml\",\"harness\":\"obligation\"}]")?;
    let output = gate(repo, "critical-proofs")?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("uncovered"));
    Ok(())
}

#[test]
#[ignore = "requires cargo-mutants and cargo-nextest"]
fn mutation_gate_rejects_unchecked_changed_behavior() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    library(repo)?;
    let source = repo.join("src/lib.rs");
    fs::write(&source, "pub fn value() -> u8 { 1 }\n")?;
    git(repo, &["init", "-q"])?;
    git(repo, &["add", "."])?;
    git(repo, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "base"])?;
    git(repo, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
    fs::write(&source, "pub fn value() -> u8 { 2 }\n#[test] fn unrelated() { assert_eq!(2, 2); }\n")?;
    let output = gate(repo, "mutation-score")?;
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("mutation score"));
    Ok(())
}

#[test]
#[ignore = "requires cargo-nextest"]
fn staged_test_commands_report_real_failing_tests() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    library(repo)?;
    fs::write(repo.join("src/lib.rs"), "#[test] fn spec_123_failure() { assert_eq!(1, 2); }\n#[test] fn ordinary_failure() { assert_eq!(1, 2); }\n")?;
    for stage in ["test-clauses", "test-remaining"] {
        let output = gate(repo, stage)?;
        assert!(!output.status.success(), "{stage}");
    }
    Ok(())
}

#[test]
#[ignore = "requires cargo-nextest"]
fn property_stage_reports_failure_from_property_suite() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    library(repo)?;
    fs::write(repo.join("src/lib.rs"), "pub fn value() {}\n")?;
    fs::create_dir(repo.join("tests"))?;
    let suite = repo.join("tests/inventory.rs");
    fs::write(&suite, "#[test] fn generated_inventory_cases() { assert_eq!(std::env::var(\"PROPTEST_CASES\").as_deref(), Ok(\"1000\")); }\n")?;
    let passing = gate(repo, "test-properties")?;
    assert!(passing.status.success(), "{}", String::from_utf8_lossy(&passing.stderr));
    fs::write(&suite, "#[test] fn generated_inventory_cases() { assert_eq!(std::env::var(\"PROPTEST_CASES\").as_deref(), Ok(\"1000\")); assert_eq!(1, 2); }\n")?;
    let output = gate(repo, "test-properties")?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("generated_inventory_cases"));
    Ok(())
}

#[test]
fn documentation_stage_reports_a_real_doctest_failure() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    fs::write(repo.join("Cargo.toml"), "[workspace]\nresolver='2'\nmembers=['core','runtime','server']\n")?;
    for name in ["core", "runtime", "server"] {
        let package = repo.join(name);
        fs::create_dir_all(package.join("src"))?;
        fs::write(package.join("Cargo.toml"), format!("[package]\nname='scarlett-{name}'\nversion='0.1.0'\nedition='2024'\n"))?;
        fs::write(package.join("src/lib.rs"), "/// ```\n/// assert_eq!(1, 2);\n/// ```\npub fn value() {}\n")?;
    }
    fs::write(repo.join("Cargo.lock"), "version = 4\n[[package]]\nname = 'scarlett-core'\nversion = '0.1.0'\n[[package]]\nname = 'scarlett-runtime'\nversion = '0.1.0'\n[[package]]\nname = 'scarlett-server'\nversion = '0.1.0'\n")?;
    let output = gate(repo, "test-docs")?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("FAILED"));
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
fn pedantic_gate_rejects_a_core_warning() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    fs::write(repo.join("Cargo.toml"), "[workspace]\nresolver='2'\nmembers=['core','runtime','server']\n")?;
    for name in ["core", "runtime", "server"] {
        let package = repo.join(name);
        fs::create_dir_all(package.join("src"))?;
        fs::write(package.join("Cargo.toml"), format!("[package]\nname='scarlett-{name}'\nversion='0.1.0'\nedition='2024'\n"))?;
        let source = if name == "core" { "pub fn result() -> Result<(), ()> { Ok(()) }" } else { "pub fn value() {}" };
        fs::write(package.join("src/lib.rs"), source)?;
    }
    let lock = "version = 4\n[[package]]\nname = 'scarlett-core'\nversion = '0.1.0'\n[[package]]\nname = 'scarlett-runtime'\nversion = '0.1.0'\n[[package]]\nname = 'scarlett-server'\nversion = '0.1.0'\n";
    fs::write(repo.join("Cargo.lock"), lock)?;
    let rejected = gate(repo, "pedantic")?;
    assert_eq!(rejected.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("missing_errors_doc"));
    Ok(())
}

#[test]
#[ignore = "requires nightly with Miri"]
fn unsafe_evidence_rejects_missing_safety_notes_and_failing_miri_tests() -> Checked {
    let dir = tempdir()?;
    let repo = dir.path();
    library(repo)?;
    let source = repo.join("src/lib.rs");
    fs::write(&source, "pub fn value() -> u8 { unsafe { std::ptr::read(&1u8) } }\n")?;
    let undocumented = gate(repo, "unsafe-evidence")?;
    assert_eq!(undocumented.status.code(), Some(1));
    fs::write(&source, "pub fn value() -> u8 {\n    // SAFETY: the pointer refers to a live byte.\n    unsafe { std::ptr::read(&1u8) }\n}\n#[test] fn fails() { assert_eq!(value(), 2); }\n")?;
    let failing = gate(repo, "unsafe-evidence")?;
    assert_eq!(failing.status.code(), Some(1));
    fs::write(&source, "pub fn value() -> u8 {\n    // SAFETY: the pointer refers to a live byte.\n    unsafe { std::ptr::read(&1u8) }\n}\n#[test] fn passes() { assert_eq!(value(), 1); }\n")?;
    let clean = gate(repo, "unsafe-evidence")?;
    assert!(clean.status.success(), "{}", String::from_utf8_lossy(&clean.stderr));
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
    let incompatible = gate(repo, "compatibility-and-dependencies")?;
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
