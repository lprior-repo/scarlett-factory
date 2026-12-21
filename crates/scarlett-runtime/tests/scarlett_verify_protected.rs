use std::{
    error::Error,
    fs,
    io::Write,
    process::{Command, Stdio},
};

use scarlett_runtime::artifacts::{ArtifactStore, rejection::RejectionHistory};
use tempfile::tempdir;

type TestResult = Result<(), Box<dyn Error>>;

fn git(repository: &std::path::Path, args: &[&str]) -> std::process::Output {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(repository)
        .args(args)
        .output()
        .expect("git must start");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn evaluator_rejects_candidate_patch_that_changes_a_protected_test() -> TestResult {
    let root = tempdir()?;
    let repository = root.path().join("candidate");
    fs::create_dir_all(repository.join("crates/fixture/tests"))?;
    git(&repository, &["init", "-q"]);

    let protected_test = repository.join("crates/fixture/tests/protected.rs");
    fs::write(&protected_test, "#[test]\nfn protected_behavior() { assert_eq!(2 + 3, 5); }\n")?;
    git(&repository, &["add", "--", "crates/fixture/tests/protected.rs"]);
    git(
        &repository,
        &[
            "-c",
            "user.name=verifier fixture",
            "-c",
            "user.email=verifier@example.invalid",
            "commit",
            "-qm",
            "trusted base",
        ],
    );
    let base = String::from_utf8(git(&repository, &["rev-parse", "HEAD"]).stdout)?
        .trim()
        .to_owned();

    fs::write(&protected_test, "#[test]\nfn protected_behavior() { assert_eq!(2 + 3, 0); }\n")?;
    git(&repository, &["add", "--", "crates/fixture/tests/protected.rs"]);
    let tree = String::from_utf8(git(&repository, &["write-tree"]).stdout)?
        .trim()
        .to_owned();
    let patch = git(&repository, &["diff", "--cached", "--binary", &base]).stdout;
    git(&repository, &["reset", "--hard", &base]);

    let store_path = root.path().join("store");
    let store = ArtifactStore::open(&store_path)?;
    store.put(&patch)?;

    let mut child = Command::new(env!("CARGO_BIN_EXE_scarlett-verify"))
        .args([
            "--checkout",
            repository.to_str().ok_or("non-UTF8 fixture path")?,
            "--base",
            &base,
            "--tree",
            &tree,
            "--package",
            "fixture",
            "--cache",
            root.path().join("cache").to_str().ok_or("non-UTF8 cache path")?,
            "--store",
            store_path.to_str().ok_or("non-UTF8 store path")?,
            "--cargo",
            "/usr/bin/false",
            "--rustc",
            "/usr/bin/false",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("verifier stdin unavailable")?
        .write_all(&patch)?;
    let output = child.wait_with_output()?;

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("manifest_policy"), "unexpected verifier result: {stderr}");
    let records = RejectionHistory::open(&store_path)?.records()?;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].code(), "manifest_policy");
    assert!(!root.path().join("cache").exists());
    Ok(())
}
