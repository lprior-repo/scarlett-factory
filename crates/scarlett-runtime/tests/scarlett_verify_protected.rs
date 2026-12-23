use ring::signature::KeyPair;
use std::{
    error::Error,
    fs,
    io,
    io::Write,
    process::{Command, Stdio},
};

use scarlett_runtime::artifacts::{
    ArtifactStore,
    access::{ArtifactAccessScope, encode_signed_binding, signed_scope_payload},
    rejection::RejectionHistory,
};
use tempfile::tempdir;

fn run_verifier(
    repository: &std::path::Path,
    base: &str,
    tree: &str,
    patch: &[u8],
    store_path: &std::path::Path,
    cache_path: &std::path::Path,
    tenant: &str,
    resource: &str,
    forged_key: bool,
) -> Result<std::process::Output, Box<dyn Error>> {
    let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
        .map_err(|error| io::Error::other(error.to_string()))?;
    let forged = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[8; 32])
        .map_err(|error| io::Error::other(error.to_string()))?;
    let scope = ArtifactAccessScope::new(tenant, resource)?;
    let signature = private.sign(&signed_scope_payload(&scope));
    let binding = encode_signed_binding(&scope, signature.as_ref())?;
    let caller_key_path = store_path.join("caller.pub");
    fs::write(
        &caller_key_path,
        if forged_key { forged.public_key().as_ref() } else { private.public_key().as_ref() },
    )?;
    let cargo = env!("CARGO");
    let rustc = std::path::Path::new(cargo).with_file_name("rustc");
    let mut child = Command::new(env!("CARGO_BIN_EXE_scarlett-verify"))
        .env("SCARLETT_ARTIFACT_CALLER_PUBLIC_KEY", &caller_key_path)
        .env("SCARLETT_AUTHENTICATED_TENANT", "worker-forged-tenant")
        .env("SCARLETT_AUTHENTICATED_RESOURCE", "worker-forged-resource")
        .args([
            "--checkout",
            repository.to_str().ok_or("non-UTF8 fixture path")?,
            "--base",
            base,
            "--tree",
            tree,
            "--package",
            "fixture",
            "--cache",
            cache_path.to_str().ok_or("non-UTF8 cache path")?,
            "--store",
            store_path.to_str().ok_or("non-UTF8 store path")?,
            "--cargo",
            cargo,
            "--rustc",
            rustc.to_str().ok_or("non-UTF8 rustc path")?,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = binding;
    input.extend_from_slice(patch);
    // A verifier that refuses the caller's key exits without reading its input.
    match child.stdin.take().ok_or("verifier stdin unavailable")?.write_all(&input) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => return Err(error.into()),
        _ => {}
    }
    Ok(child.wait_with_output()?)
}

type TestResult = Result<(), Box<dyn Error>>;

fn signed_binding(tenant: &str, resource: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
        .map_err(|error| io::Error::other(error.to_string()))?;
    let scope = ArtifactAccessScope::new(tenant, resource)?;
    let signature = private.sign(&signed_scope_payload(&scope));
    Ok(encode_signed_binding(&scope, signature.as_ref())?)
}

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
    fs::create_dir_all(repository.join("crates/fixture/src"))?;
    fs::create_dir_all(repository.join("crates/fixture/tests"))?;
    fs::write(
        repository.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/fixture\"]\n",
    )?;
    fs::write(
        repository.join("crates/fixture/Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(repository.join("crates/fixture/src/lib.rs"), "pub fn placeholder() {}\n")?;
    let protected_test = repository.join("crates/fixture/tests/protected.rs");
    fs::write(&protected_test, "#[test]\nfn protected_behavior() { assert_eq!(2 + 3, 5); }\n")?;
    let locked = Command::new(env!("CARGO"))
        .args(["generate-lockfile", "--offline"])
        .env("CARGO_HOME", root.path().join("cargo-home"))
        .current_dir(&repository)
        .status()?;
    assert!(locked.success(), "fixture lockfile");
    git(&repository, &["init", "-q"]);
    git(&repository, &["add", "--", "."]);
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
    let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
        .map_err(|error| io::Error::other(error.to_string()))?;
    let store = ArtifactStore::initialize_with_trusted_caller_authority(
        &store_path, private.public_key().as_ref(),
    )?;
    let owner_access = store.authorize_signed_binding(&signed_binding("tenant-a", "repository-a")?)?;
    store.put_scoped(&owner_access, &patch)?;

    let cache_path = root.path().join("cache");
    let forged_authority = run_verifier(
        &repository, &base, &tree, &patch, &store_path, &cache_path,
        "tenant-a", "repository-a", true,
    )?;
    assert!(!forged_authority.status.success());
    assert!(String::from_utf8_lossy(&forged_authority.stderr).contains("caller authority"));
    assert!(!cache_path.exists());

    let unauthorized = run_verifier(
        &repository,
        &base,
        &tree,
        &patch,
        &store_path,
        &cache_path,
        "tenant-b",
        "repository-a",
        false,
    )?;
    assert!(!unauthorized.status.success());
    assert!(String::from_utf8_lossy(&unauthorized.stderr).contains("PermissionDenied"));
    assert!(!cache_path.exists());
    assert!(RejectionHistory::open(&store_path)?.records()?.is_empty());
    assert_eq!(
        String::from_utf8(git(&repository, &["rev-parse", "HEAD"]).stdout)?.trim(),
        base
    );

    let output = run_verifier(
        &repository,
        &base,
        &tree,
        &patch,
        &store_path,
        &cache_path,
        "tenant-a",
        "repository-a",
        false,
    )?;

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("manifest_policy"), "unexpected verifier result: {stderr}");
    assert!(
        stderr.contains("crates/fixture/tests/protected.rs")
            && stderr.contains("is outside the paths that a candidate for package"),
        "expected protected-test policy rejection, got: {stderr}"
    );
    let records = RejectionHistory::open(&store_path)?.records()?;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].code(), "manifest_policy");
    assert!(!root.path().join("cache").exists());
    Ok(())
}

#[test]
fn operator_pins_one_caller_key_and_cannot_replace_it() -> TestResult {
    let temporary = tempfile::tempdir()?;
    let store = temporary.path().join("store");
    fs::create_dir(&store)?;
    let first = temporary.path().join("first.pub");
    let second = temporary.path().join("second.pub");
    let short = temporary.path().join("short.pub");
    fs::write(&first, [1; 32])?;
    fs::write(&second, [2; 32])?;
    fs::write(&short, [3; 31])?;
    let trust = |key: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_scarlett-verify"))
            .arg("trust-caller")
            .arg("--store")
            .arg(&store)
            .arg("--public-key")
            .arg(key)
            .output()
    };

    let missing = run_verifier(
        temporary.path(), "base", "tree", b"", &store, temporary.path(), "tenant", "resource", false,
    )?;
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("scarlett-verify trust-caller"));

    assert!(!trust(&short)?.status.success());
    assert!(!store.join("trusted-caller.pub").exists());
    assert!(trust(&first)?.status.success());
    assert!(trust(&first)?.status.success());
    let replaced = trust(&second)?;
    assert!(!replaced.status.success());
    assert!(String::from_utf8_lossy(&replaced.stderr).contains("already pinned to another key"));
    assert_eq!(fs::read(store.join("trusted-caller.pub"))?, [1; 32]);
    Ok(())
}

#[test]
fn verifier_rejects_cross_tenant_artifact_before_checkout_or_cache_effects() -> TestResult {
    let root = tempdir()?;
    let repository = root.path().join("candidate");
    fs::create_dir(&repository)?;
    git(&repository, &["init", "-q"]);
    fs::write(repository.join("value.txt"), "trusted\n")?;
    git(&repository, &["add", "value.txt"]);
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
    let patch = b"untrusted patch bytes";
    let tree = String::from_utf8(git(&repository, &["rev-parse", "HEAD^{tree}"]).stdout)?
        .trim()
        .to_owned();
    let store_path = root.path().join("store");
    let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
        .map_err(|error| io::Error::other(error.to_string()))?;
    let store = ArtifactStore::initialize_with_trusted_caller_authority(
        &store_path, private.public_key().as_ref(),
    )?;
    let owner_access = store.authorize_signed_binding(&signed_binding("tenant-a", "repository-a")?)?;
    store.put_scoped(&owner_access, patch)?;

    let output = run_verifier(
        &repository,
        &base,
        &tree,
        patch,
        &store_path,
        &root.path().join("cache"),
        "tenant-b",
        "repository-a",
        false,
    )?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("PermissionDenied"));
    assert!(!root.path().join("cache").exists());
    assert!(RejectionHistory::open(&store_path)?.records()?.is_empty());
    assert_eq!(
        String::from_utf8(git(&repository, &["rev-parse", "HEAD"]).stdout)?.trim(),
        base
    );
    Ok(())
}

#[test]
fn verifier_rejects_artifact_from_another_logical_resource() -> TestResult {
    let root = tempdir()?;
    let repository = root.path().join("candidate");
    fs::create_dir(&repository)?;
    git(&repository, &["init", "-q"]);
    fs::write(repository.join("value.txt"), "trusted\n")?;
    git(&repository, &["add", "value.txt"]);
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
    let patch = b"untrusted patch bytes";
    let tree = String::from_utf8(git(&repository, &["rev-parse", "HEAD^{tree}"]).stdout)?
        .trim()
        .to_owned();
    let store_path = root.path().join("store");
    let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
        .map_err(|error| io::Error::other(error.to_string()))?;
    let store = ArtifactStore::initialize_with_trusted_caller_authority(
        &store_path, private.public_key().as_ref(),
    )?;
    let owner_access = store.authorize_signed_binding(&signed_binding("tenant-a", "repository-a")?)?;
    store.put_scoped(&owner_access, patch)?;

    let output = run_verifier(
        &repository,
        &base,
        &tree,
        patch,
        &store_path,
        &root.path().join("cache"),
        "tenant-a",
        "repository-b",
        false,
    )?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("PermissionDenied"));
    assert!(!root.path().join("cache").exists());
    assert!(RejectionHistory::open(&store_path)?.records()?.is_empty());
    assert_eq!(
        String::from_utf8(git(&repository, &["rev-parse", "HEAD"]).stdout)?.trim(),
        base
    );
    Ok(())
}
