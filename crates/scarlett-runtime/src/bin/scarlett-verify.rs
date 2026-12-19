//! Independent verifier for a private, freshly cloned, operator-controlled checkout.
//! Returns evidence, never a signing key or publication authorization.
use std::error::Error;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use clap::Parser;
use scarlett_core::verification::passed_tests;
use scarlett_runtime::artifacts::{
    ArtifactStore, MAX_ARTIFACT_BYTES, VerificationCache, VerificationInputs,
};
use scarlett_runtime::sandbox::{
    AllowedRoots, DEFAULT_STAGING_LIMIT_BYTES, JobRequest, JobSpec, JobStatus, Toolchain,
    supervisor,
};
use serde_json::json;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Parser)]
struct Verification {
    #[arg(long)]
    checkout: PathBuf,
    #[arg(long)]
    base: String,
    #[arg(long)]
    tree: String,
    #[arg(long)]
    package: String,
    #[arg(long)]
    cache: PathBuf,
    #[arg(long, env = "SCARLETT_ARTIFACT_STORE")]
    store: PathBuf,
    #[arg(long, env = "SCARLETT_CARGO")]
    cargo: PathBuf,
    #[arg(long, env = "SCARLETT_RUSTC")]
    rustc: PathBuf,
}

impl Verification {
    fn git(&self, args: &[&str]) -> Result<String> {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(&self.checkout)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err("independent Git check failed".into());
        }
        Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
    }

    fn check(&self, tree: &str) -> Result<()> {
        if self.git(&["rev-parse", "HEAD"])? != self.base
            || self.git(&["write-tree"])? != tree
            || !self
                .git(&["ls-files", "--modified", "--deleted", "--others"])?
                .is_empty()
        {
            return Err("independent checkout differs from the pinned inputs".into());
        }
        Ok(())
    }

    fn clone_private(&self, destination: &Path) -> Result<()> {
        let source = self.checkout.canonicalize()?;
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "clone",
                "--no-local",
                "--no-hardlinks",
                "--no-checkout",
                "--",
            ])
            .arg(source)
            .arg(destination)
            .output()?;
        if !output.status.success() {
            return Err("could not create private verification checkout".into());
        }
        Ok(())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut v = Verification::parse();
    let mut approved = Vec::new();
    io::stdin()
        .take(MAX_ARTIFACT_BYTES as u64 + 1)
        .read_to_end(&mut approved)?;
    if approved.is_empty() || approved.len() > MAX_ARTIFACT_BYTES {
        return Err("invalid patch size".into());
    }
    let artifact = blake3::hash(&approved).to_hex().to_string();
    let store = ArtifactStore::open(&v.store)?;
    if store.get(&artifact)? != approved {
        return Err("artifact does not match approved patch".into());
    }
    v.check(&v.git(&["rev-parse", "HEAD^{tree}"])?)?;
    let temp = tempfile::tempdir()?;
    let private_checkout = temp.path().join("checkout");
    v.clone_private(&private_checkout)?;
    v.checkout = private_checkout;
    let base = v.base.clone();
    v.git(&["checkout", "--detach", &base])?;
    v.check(&v.git(&["rev-parse", "HEAD^{tree}"])?)?;
    let patch = temp.path().join("change.patch");
    let mut file = std::fs::File::create_new(&patch)?;
    file.write_all(&approved)?;
    if !approved.ends_with(b"\n") {
        file.write_all(b"\n")?;
    }
    drop(file);
    v.git(&[
        "apply",
        "--index",
        "--whitespace=error",
        "--",
        patch.to_str().ok_or("non-UTF8 path")?,
    ])?;
    v.check(&v.tree)?;
    let version = Command::new(&v.rustc).arg("-Vv").output()?;
    if !version.status.success() {
        return Err("could not identify compiler".into());
    }
    let toolchain = String::from_utf8(version.stdout)?;
    let toolchain = toolchain.trim();
    let cargo_version = Command::new(&v.cargo).arg("-V").output()?;
    if !cargo_version.status.success() {
        return Err("could not identify Cargo version".into());
    }
    let cargo_version = String::from_utf8(cargo_version.stdout)?;
    let cargo_version = cargo_version.trim();
    let inputs = VerificationInputs::new(
        &v.tree,
        toolchain,
        "scarlett-cargo-v1",
        [
            ("package".into(), v.package.clone()),
            ("artifact".into(), artifact.clone()),
            ("base".into(), v.base.clone()),
            ("cargo".into(), cargo_version.to_owned()),
        ],
    )?;
    // The evidence cache is written only after today's independent run passes;
    // it never skips verification or decides whether verified output is emitted.
    let (_cancel, rx) = tokio::sync::watch::channel(false);
    let outcome = supervisor::run(
        JobSpec {
            roots: AllowedRoots {
                worktree: v.checkout.canonicalize()?,
                temp: temp.path().to_owned(),
            },
            toolchain: Toolchain {
                cargo: v.cargo.clone(),
                rustc: v.rustc.clone(),
            },
            request: JobRequest::CargoTest {
                package: v.package.clone(),
                filter: None,
            },
            directory: None,
            timeout: Duration::from_secs(900),
            output_limit_bytes: 1_048_576,
            staging_limit_bytes: DEFAULT_STAGING_LIMIT_BYTES,
            cpu_seconds: Some(300),
        },
        rx,
    )
    .await?;
    if outcome.status != JobStatus::Succeeded || outcome.exit_code != Some(0) {
        return Err(format!(
            "independent tests failed: {:?}: {}",
            outcome.status, outcome.stderr
        )
        .into());
    }
    let passed = passed_tests(&outcome.stdout).ok_or("no passing unfiltered test evidence")?;
    v.check(&v.tree)?;
    let evidence = json!({"tree":v.tree, "base":v.base, "toolchain":toolchain, "policy":"scarlett-cargo-v1",
        "artifact_id":artifact, "package":v.package, "passed":passed, "failed":0, "ignored":0});
    let bytes = serde_json::to_vec(&evidence)?;
    if let Err(error) = VerificationCache::open(&v.cache)
        .and_then(|cache| cache.record_after_verification(&inputs, &bytes).map(|_| ()))
    {
        eprintln!("could not update verification evidence cache: {error}");
    }
    io::stdout().write_all(&bytes)?;
    Ok(())
}
