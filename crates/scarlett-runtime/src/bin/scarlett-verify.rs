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

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

const MAX_REQUIRED_TESTS: usize = 32;
const MAX_REQUIRED_TEST_NAME_BYTES: usize = 128;
const TRUSTED_POLICY_FILE: &str = ".scarlett-verification-policy.json";
const PROTECTED_PATHS: [&str; 4] = [
    ":(glob)**/tests/**",
    ":(glob)**/Cargo.toml",
    ":(glob)**/Cargo.lock",
    ":(glob)**/.scarlett-verification-policy.json",
];

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustedPolicy {
    policy: String,
    package: String,
    required_tests: Vec<String>,
}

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
    /// Mandatory test name that must run exactly once and pass in the
    /// unfiltered Cargo output. Repeatable. Absent keeps generic verification.
    #[arg(long = "require-test")]
    require_tests: Vec<String>,
}

/// Rejects malformed, oversized, or duplicate mandatory test names.
fn validate_required_tests(tests: &[String]) -> Result<()> {
    if tests.len() > MAX_REQUIRED_TESTS {
        return Err(format!("too many required tests: {}", tests.len()).into());
    }
    for name in tests {
        if name.is_empty()
            || name.len() > MAX_REQUIRED_TEST_NAME_BYTES
            || name.contains([',', '\n'])
        {
            return Err(format!("invalid required test name: {name:?}").into());
        }
    }
    let mut sorted = tests.to_vec();
    sorted.sort();
    if sorted.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("duplicate required test name".into());
    }
    Ok(())
}

/// Requires each mandatory name to appear exactly once as a passing harness
/// line and never as ignored or failed. Rejects missing, skipped, failed, and
/// ambiguous duplicate results across harnesses.
fn check_required_tests(stdout: &str, required: &[String]) -> Result<()> {
    for name in required {
        let prefix = format!("test {name} ... ");
        let mut ok = 0usize;
        let mut ignored = 0usize;
        let mut failed = 0usize;
        for line in stdout.lines() {
            let Some(rest) = line.trim_start().strip_prefix(&prefix) else {
                continue;
            };
            match rest.trim_end() {
                "ok" => ok += 1,
                "ignored" => ignored += 1,
                "FAILED" => failed += 1,
                _ => {}
            }
        }
        if failed > 0 {
            return Err(format!("required test {name} failed").into());
        }
        if ignored > 0 {
            return Err(format!("required test {name} was ignored").into());
        }
        match ok {
            0 => return Err(format!("required test {name} produced no passing evidence").into()),
            1 => {}
            count => {
                return Err(format!(
                    "required test {name} ran {count} times; harnesses must agree on one result"
                )
                .into());
            }
        }
    }
    Ok(())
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

    /// Keeps tests, Cargo manifests/locks, and verification policy byte-identical
    /// to the trusted base before any candidate test process is started.
    fn policy_review(&self) -> Result<()> {
        let mut command = Command::new("/usr/bin/git");
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(&self.checkout)
            .args(["-c", "core.hooksPath=/dev/null", "diff", "--quiet"])
            .args([
                "--no-ext-diff",
                "--no-renames",
                &self.base,
                &self.tree,
                "--",
            ])
            .args(PROTECTED_PATHS);
        let output = command.output().map_err(|error| {
            format!("policy review could not compare protected inputs: {error}")
        })?;
        match output.status.code() {
            Some(0) => {}
            Some(1) => {
                return Err(
                    "policy review rejected: protected tests, manifests, or policy differ from the trusted base".into(),
                );
            }
            _ => {
                return Err(
                    "policy review could not compare protected inputs against the trusted base"
                        .into(),
                );
            }
        }

        let names = self
            .git(&[
                "ls-tree",
                "--name-only",
                &self.base,
                "--",
                TRUSTED_POLICY_FILE,
            ])
            .map_err(|error| format!("policy review could not read trusted policy: {error}"))?;
        if names.is_empty() {
            return Ok(());
        }
        if names != TRUSTED_POLICY_FILE {
            return Err(
                "policy review rejected: trusted policy path is not a regular root file".into(),
            );
        }
        let spec = format!("{}:{TRUSTED_POLICY_FILE}", self.base);
        let contents = self
            .git(&["show", &spec])
            .map_err(|error| format!("policy review could not read trusted policy: {error}"))?;
        let policy: TrustedPolicy = serde_json::from_str(&contents)
            .map_err(|error| format!("policy review rejected: invalid trusted policy: {error}"))?;
        validate_required_tests(&policy.required_tests).map_err(|error| {
            format!("policy review rejected: invalid trusted required tests: {error}")
        })?;
        let mut expected_tests = policy.required_tests;
        expected_tests.sort_unstable();
        let mut requested_tests = self.require_tests.clone();
        requested_tests.sort_unstable();
        if policy.policy != "scarlett-cargo-v1"
            || policy.package != self.package
            || !expected_tests
                .iter()
                .all(|test| requested_tests.binary_search(test).is_ok())
        {
            return Err(
                "policy review rejected: verifier package or required tests do not satisfy trusted policy".into(),
            );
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
    validate_required_tests(&v.require_tests)?;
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
    v.policy_review()?;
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
    let required_tests_json = serde_json::Value::Array(
        v.require_tests
            .iter()
            .map(|name| serde_json::Value::String(name.clone()))
            .collect(),
    );
    let mut inputs = vec![
        ("package".into(), v.package.clone()),
        ("artifact".into(), artifact.clone()),
        ("base".into(), v.base.clone()),
        ("cargo".into(), cargo_version.to_owned()),
    ];
    if !v.require_tests.is_empty() {
        inputs.push((
            "required_tests".into(),
            v.require_tests
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(","),
        ));
    }
    let inputs = VerificationInputs::new(&v.tree, toolchain, "scarlett-cargo-v1", inputs)?;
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
    check_required_tests(&outcome.stdout, &v.require_tests)?;
    v.check(&v.tree)?;
    let mut evidence = json!({"tree":v.tree, "base":v.base, "toolchain":toolchain, "policy":"scarlett-cargo-v1",
        "artifact_id":artifact, "package":v.package, "passed":passed, "failed":0, "ignored":0});
    if !v.require_tests.is_empty() {
        evidence["required_tests"] = required_tests_json;
    }
    let bytes = serde_json::to_vec(&evidence)?;
    if let Err(error) = VerificationCache::open(&v.cache)
        .and_then(|cache| cache.record_after_verification(&inputs, &bytes).map(|_| ()))
    {
        eprintln!("could not update verification evidence cache: {error}");
    }
    io::stdout().write_all(&bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Result, check_required_tests, validate_required_tests};

    fn green_stdout() -> String {
        "running 1 test\n\
         test adds_pair ... ok\n\
         \n\
         test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
            .to_owned()
    }

    #[test]
    fn required_passing_test_is_accepted() -> Result<()> {
        check_required_tests(&green_stdout(), &["adds_pair".to_owned()])
    }

    #[test]
    fn missing_required_test_is_rejected() -> Result<()> {
        assert!(check_required_tests(&green_stdout(), &["other_test".to_owned()]).is_err());
        Ok(())
    }

    #[test]
    fn ignored_required_test_is_rejected() -> Result<()> {
        let stdout = green_stdout().replace("test adds_pair ... ok", "test adds_pair ... ignored");
        assert!(check_required_tests(&stdout, &["adds_pair".to_owned()]).is_err());
        Ok(())
    }

    #[test]
    fn failed_required_test_is_rejected() -> Result<()> {
        let stdout = green_stdout().replace("test adds_pair ... ok", "test adds_pair ... FAILED");
        assert!(check_required_tests(&stdout, &["adds_pair".to_owned()]).is_err());
        Ok(())
    }

    #[test]
    fn duplicate_passing_required_test_is_rejected() -> Result<()> {
        let stdout = format!("{}{}", green_stdout(), green_stdout());
        assert!(check_required_tests(&stdout, &["adds_pair".to_owned()]).is_err());
        Ok(())
    }

    #[test]
    fn empty_required_list_is_a_no_op() -> Result<()> {
        check_required_tests(&green_stdout(), &[])
    }

    #[test]
    fn duplicate_required_names_are_rejected() {
        assert!(validate_required_tests(&["a".to_owned(), "a".to_owned()]).is_err());
    }

    #[test]
    fn malformed_required_names_are_rejected() {
        assert!(validate_required_tests(&[String::new()]).is_err());
        assert!(validate_required_tests(&["has,comma".to_owned()]).is_err());
        assert!(validate_required_tests(&["has\nnewline".to_owned()]).is_err());
        let many: Vec<String> = (0..33).map(|i| format!("test_{i}")).collect();
        assert!(validate_required_tests(&many).is_err());
        let ok: Vec<String> = (0..32).map(|i| format!("test_{i}")).collect();
        assert!(validate_required_tests(&ok).is_ok());
    }
}
