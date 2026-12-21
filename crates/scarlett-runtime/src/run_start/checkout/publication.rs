use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;

#[derive(Clone, Copy)]
pub(super) struct ReceiptBinding<'a> {
    pub task_id: &'a str,
    pub generation: u64,
    pub worker_id: &'a str,
    pub tree: &'a str,
    pub base: &'a str,
    pub branch: &'a str,
    pub repository: &'a str,
    pub package: &'a str,
    pub passed: u64,
    pub toolchain: &'a str,
    pub artifact_id: &'a str,
    pub public_key: &'a [u8],
    pub signature: &'a [u8],
    pub now: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReceipt {
    policy: Option<String>,
    task_id: Option<String>,
    generation: Option<u64>,
    worker_id: Option<String>,
    tree: Option<String>,
    base: Option<String>,
    branch: Option<String>,
    repository: Option<String>,
    package: Option<String>,
    passed: Option<u64>,
    failed: Option<u64>,
    ignored: Option<u64>,
    approved: Option<bool>,
    toolchain: Option<String>,
    expires: Option<i64>,
    artifact_id: Option<String>,
    #[serde(default)]
    required_tests: Option<Vec<String>>,
}

struct Receipt {
    policy: String,
    task_id: String,
    generation: u64,
    worker_id: String,
    tree: String,
    base: String,
    branch: String,
    repository: String,
    package: String,
    passed: u64,
    failed: u64,
    ignored: u64,
    approved: bool,
    toolchain: String,
    expires: i64,
    artifact_id: String,
    required_tests: Option<Vec<String>>,
}

impl TryFrom<RawReceipt> for Receipt {
    type Error = ReceiptRejection;

    fn try_from(raw: RawReceipt) -> Result<Self, Self::Error> {
        Ok(Self {
            policy: required_text(raw.policy)?,
            task_id: required_text(raw.task_id)?,
            generation: required(raw.generation)?,
            worker_id: required_text(raw.worker_id)?,
            tree: required_text(raw.tree)?,
            base: required_text(raw.base)?,
            branch: required_text(raw.branch)?,
            repository: required_text(raw.repository)?,
            package: required_text(raw.package)?,
            passed: required(raw.passed)?,
            failed: required(raw.failed)?,
            ignored: required(raw.ignored)?,
            approved: required(raw.approved)?,
            toolchain: required_text(raw.toolchain)?,
            expires: required(raw.expires)?,
            artifact_id: required_text(raw.artifact_id)?,
            required_tests: raw.required_tests,
        })
    }
}

fn required<T>(value: Option<T>) -> Result<T, ReceiptRejection> {
    value.ok_or(ReceiptRejection::MissingBinding)
}

fn required_text(value: Option<String>) -> Result<String, ReceiptRejection> {
    value
        .filter(|value| !value.trim().is_empty())
        .ok_or(ReceiptRejection::MissingBinding)
}

fn parse_receipt(bytes: &[u8]) -> Result<Receipt, ReceiptRejection> {
    let raw: RawReceipt =
        serde_json::from_slice(bytes).map_err(|_| ReceiptRejection::InvalidReceipt)?;
    raw.try_into()
}

/// Typed internal rejection reasons for a receipt refused before publication.
/// Every variant is classified before any push is attempted so publication can
/// distinguish malformed, incomplete, stale, and mismatched evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReceiptRejection {
    /// The signed bytes could not be parsed as the closed receipt schema.
    InvalidReceipt,
    /// A mandatory receipt claim was absent or a mandatory identity was blank.
    MissingBinding,
    /// Signed under a policy other than the accepted publication policy.
    Policy,
    /// Signed for a different worktree tree than the one being published.
    Tree,
    /// Signed without approval authority for this publication: wrong worker
    /// or the independent approval bit is unset.
    Authority,
    /// Validly signed but fenced out by a superseded generation lease.
    Stale,
    /// The expiry is outside the accepted time window.
    Expiry,
    /// The receipt is bound to a different task identity.
    IdentityMismatch,
    /// Signed but some other bound field (base, branch, repository, package,
    /// test evidence, toolchain, artifact) does not match exactly.
    Mismatch,
}

impl ReceiptRejection {
    fn message(self) -> &'static str {
        match self {
            Self::InvalidReceipt | Self::MissingBinding => "Invalid receipt JSON",
            Self::Policy => "Verification receipt policy is not scarlett-cargo-v1",
            Self::Tree => "Verification receipt tree does not match the published tree",
            Self::Authority => {
                "Verification receipt worker approval does not authorize this publication"
            }
            Self::Stale | Self::Expiry => {
                "Verification receipt is signed stale: expired or fenced by a newer generation"
            }
            Self::IdentityMismatch | Self::Mismatch => {
                "Verification receipt does not match this publication"
            }
        }
    }
}

pub(super) fn verify_receipt(bytes: &[u8], binding: ReceiptBinding<'_>) -> Result<(), String> {
    UnparsedPublicKey::new(&ED25519, binding.public_key)
        .verify(bytes, binding.signature)
        .map_err(|_| "Independent receipt signature is invalid")?;
    let receipt = parse_receipt(bytes).map_err(|rejection| rejection.message().to_owned())?;
    let expires_in_window =
        receipt.expires > binding.now && receipt.expires <= binding.now.saturating_add(3600);
    let matches = receipt.policy == "scarlett-cargo-v1"
        && receipt.task_id == binding.task_id
        && receipt.worker_id == binding.worker_id
        && receipt.base == binding.base
        && receipt.branch == binding.branch
        && receipt.repository == binding.repository
        && receipt.package == binding.package
        && receipt.passed == binding.passed
        && receipt.passed > 0
        && receipt.failed == 0
        && receipt.ignored == 0
        && receipt.approved
        && receipt.toolchain == binding.toolchain
        && receipt.artifact_id == binding.artifact_id
        && required_tests_valid(receipt.required_tests.as_ref(), receipt.passed)
        && expires_in_window;
    if scarlett_core::guards::publish(
        binding.generation,
        receipt.generation,
        matches,
        receipt.tree == binding.tree,
    ) {
        return Ok(());
    }
    Err(receipt_rejection(&receipt, binding, expires_in_window)
        .message()
        .to_owned())
}

/// Classifies why a signed receipt failed the publication gate, with a fixed
/// precedence so callers get the most actionable reason first.
fn receipt_rejection(
    receipt: &Receipt,
    binding: ReceiptBinding<'_>,
    expires_in_window: bool,
) -> ReceiptRejection {
    if receipt.policy != "scarlett-cargo-v1" {
        ReceiptRejection::Policy
    } else if receipt.tree != binding.tree {
        ReceiptRejection::Tree
    } else if receipt.worker_id != binding.worker_id || !receipt.approved {
        ReceiptRejection::Authority
    } else if binding.generation == 0 || receipt.generation != binding.generation {
        ReceiptRejection::Stale
    } else if !expires_in_window {
        ReceiptRejection::Expiry
    } else if receipt.task_id != binding.task_id {
        ReceiptRejection::IdentityMismatch
    } else {
        ReceiptRejection::Mismatch
    }
}

/// Optional required_tests binding: absent is fine; present must be a bounded,
/// duplicate-free, non-empty list no larger than the passed-test count.
fn required_tests_valid(required: Option<&Vec<String>>, passed: u64) -> bool {
    let Some(tests) = required else {
        return true;
    };
    if tests.is_empty() || tests.len() > 32 {
        return false;
    }
    if !u64::try_from(tests.len()).is_ok_and(|count| count <= passed) {
        return false;
    }
    tests
        .iter()
        .enumerate()
        .all(|(index, name)| !name.trim().is_empty() && !tests[..index].contains(name))
}

/// Pushes the verified commit with an exact no-clobber lease. A rejected target
/// means the remote branch moved or appeared after verification: classify it as
/// such so publication demands fresh re-verification instead of a bare retry.
pub(super) fn push_verified(
    command: &mut Command,
    remote: &str,
    commit: &str,
    target: &str,
    mut active: impl FnMut() -> bool,
) -> Result<(), String> {
    command.args([
        "push",
        "--porcelain",
        &format!("--force-with-lease={target}:"),
        remote,
        &format!("{commit}:{target}"),
    ]);
    publish_push(command, target, &mut active)
}

fn publish_push(
    command: &mut Command,
    target: &str,
    active: &mut impl FnMut() -> bool,
) -> Result<(), String> {
    if !active() {
        return Err("No active writable repository binding".to_owned());
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("Git failed to start: {e}"))?;
    loop {
        std::thread::sleep(Duration::from_millis(100));
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!(
                    "Git push failed ({status}); check whether {target} moved or appeared and re-run independent verification before retrying"
                ));
            }
            Ok(None) if active() => continue,
            Ok(None) | Err(_) => break,
        }
    }
    let _ = rustix::process::kill_process_group(
        rustix::process::Pid::from_child(&child),
        rustix::process::Signal::KILL,
    );
    let _ = child.wait();
    Err("Git push interrupted, verify the remote branch before retrying".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;
    use serde_json::json;
    use std::cell::Cell;
    use std::fs;
    use std::path::Path;

    fn binding<'a>() -> ReceiptBinding<'a> {
        ReceiptBinding {
            task_id: "task-1",
            generation: 4,
            worker_id: "worker-a",
            tree: "a".repeat(40).leak(),
            base: "b".repeat(40).leak(),
            branch: "workers/change-1",
            repository: "https://example.test/repo.git",
            package: "scarlett",
            passed: 3,
            toolchain: "stable-2026-12-01",
            artifact_id: "artifact-1",
            public_key: &[0; 32],
            signature: &[0; 64],
            now: 100,
        }
    }

    fn verify_signed(bytes: &[u8], binding: ReceiptBinding<'_>) -> Result<(), String> {
        let seed = [7; 32];
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed)
            .expect("fixed Ed25519 seed is valid");
        let signature = key.sign(bytes);
        verify_receipt(
            bytes,
            ReceiptBinding {
                public_key: key.public_key().as_ref(),
                signature: signature.as_ref(),
                ..binding
            },
        )
    }

    fn receipt(binding: ReceiptBinding<'_>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "policy":"scarlett-cargo-v1",
            "task_id":binding.task_id,
            "generation":binding.generation,
            "worker_id":binding.worker_id,
            "tree":binding.tree,
            "base":binding.base,
            "branch":binding.branch,
            "repository":binding.repository,
            "package":binding.package,
            "passed":binding.passed,
            "failed":0,
            "ignored":0,
            "approved":true,
            "toolchain":binding.toolchain,
            "expires":200,
            "artifact_id":binding.artifact_id
        }))
        .expect("test receipt serializes")
    }

    #[test]
    fn receipt_binds_tree_base_worker_generation_and_artifact_bytes() {
        let expected = binding();
        let bytes = receipt(expected);
        assert!(verify_signed(&bytes, expected).is_ok());

        for (key, replacement) in [
            ("tree", json!("c".repeat(40))),
            ("base", json!("d".repeat(40))),
            ("worker_id", json!("worker-b")),
            ("generation", json!(3)),
            ("artifact_id", json!("different-artifact")),
        ] {
            let mut changed_value: serde_json::Value =
                serde_json::from_slice(&bytes).expect("valid JSON");
            changed_value[key] = replacement;
            let changed = serde_json::to_vec(&changed_value).expect("test JSON serializes");
            assert!(verify_signed(&changed, expected).is_err(), "{key}");
        }
    }

    #[test]
    fn receipt_requires_test_evidence_and_exact_toolchain_and_branch() {
        let expected = binding();
        let bytes = receipt(expected);
        assert!(verify_signed(&bytes, expected).is_ok());

        let mut missing_evidence: serde_json::Value =
            serde_json::from_slice(&bytes).expect("valid JSON");
        missing_evidence
            .as_object_mut()
            .expect("receipt is an object")
            .remove("passed");
        let missing_evidence = serde_json::to_vec(&missing_evidence).expect("test JSON serializes");
        assert!(verify_signed(&missing_evidence, expected).is_err());

        let mut zero_evidence: serde_json::Value =
            serde_json::from_slice(&bytes).expect("valid JSON");
        zero_evidence["passed"] = json!(0);
        let zero_evidence = serde_json::to_vec(&zero_evidence).expect("test JSON serializes");
        assert!(verify_signed(&zero_evidence, expected).is_err());

        let wrong_toolchain = ReceiptBinding {
            toolchain: "stable-2026-11-01",
            ..expected
        };
        assert!(verify_signed(&bytes, wrong_toolchain).is_err());

        let wrong_branch = ReceiptBinding {
            branch: "workers/other-change",
            ..expected
        };
        assert!(verify_signed(&bytes, wrong_branch).is_err());
    }

    #[test]
    fn receipt_rejects_missing_mandatory_bindings_during_acceptance() {
        let expected = binding();
        let bytes = receipt(expected);
        let base: serde_json::Value = serde_json::from_slice(&bytes).expect("valid JSON");
        for key in [
            "policy",
            "task_id",
            "generation",
            "worker_id",
            "tree",
            "base",
            "branch",
            "repository",
            "package",
            "passed",
            "failed",
            "ignored",
            "approved",
            "toolchain",
            "expires",
            "artifact_id",
        ] {
            let mut missing = base.clone();
            missing
                .as_object_mut()
                .expect("receipt is an object")
                .remove(key);
            let missing = serde_json::to_vec(&missing).expect("test JSON serializes");
            assert!(
                matches!(
                    parse_receipt(&missing),
                    Err(ReceiptRejection::MissingBinding)
                ),
                "{key} must be mandatory"
            );
            assert_eq!(
                verify_signed(&missing, expected),
                Err("Invalid receipt JSON".to_owned()),
                "{key} must be rejected at the acceptance boundary"
            );
        }

        for key in [
            "policy",
            "task_id",
            "worker_id",
            "tree",
            "base",
            "branch",
            "repository",
            "package",
            "toolchain",
            "artifact_id",
        ] {
            let mut blank = base.clone();
            blank[key] = json!("  \t ");
            let blank = serde_json::to_vec(&blank).expect("test JSON serializes");
            assert!(
                matches!(parse_receipt(&blank), Err(ReceiptRejection::MissingBinding)),
                "{key} must not be blank"
            );
            assert!(verify_signed(&blank, expected).is_err(), "{key}");
        }

        let mut null_required = base;
        null_required["approved"] = serde_json::Value::Null;
        let null_required = serde_json::to_vec(&null_required).expect("test JSON serializes");
        assert!(matches!(
            parse_receipt(&null_required),
            Err(ReceiptRejection::MissingBinding)
        ));
    }

    #[test]
    fn receipt_classifies_identity_mismatch_and_expiry_as_typed_rejections() {
        let expected = binding();
        let base: serde_json::Value =
            serde_json::from_slice(&receipt(expected)).expect("valid JSON");

        let mut wrong_identity = base.clone();
        wrong_identity["task_id"] = json!("other-task");
        let wrong_identity = serde_json::to_vec(&wrong_identity).expect("test JSON serializes");
        let wrong_identity = parse_receipt(&wrong_identity).expect("receipt schema is complete");
        assert_eq!(
            receipt_rejection(&wrong_identity, expected, true),
            ReceiptRejection::IdentityMismatch
        );

        let mut expired = base;
        expired["expires"] = json!(expected.now);
        let expired = serde_json::to_vec(&expired).expect("test JSON serializes");
        let expired = parse_receipt(&expired).expect("receipt schema is complete");
        assert_eq!(
            receipt_rejection(&expired, expected, false),
            ReceiptRejection::Expiry
        );
    }

    #[test]
    fn receipt_requires_fresh_approval_and_exact_schema() {
        let expected = binding();
        let bytes = receipt(expected);
        for expires in [100, 3701] {
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).expect("valid JSON");
            value["expires"] = json!(expires);
            let changed = serde_json::to_vec(&value).expect("test JSON serializes");
            assert!(verify_signed(&changed, expected).is_err());
        }
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).expect("valid JSON");
        value["unexpected"] = json!(true);
        let changed = serde_json::to_vec(&value).expect("test JSON serializes");
        assert!(verify_signed(&changed, expected).is_err());
        let mut invalid_signature = expected;
        invalid_signature.signature = &[0; 64];
        invalid_signature.public_key = &[0; 32];
        assert!(verify_receipt(&bytes, invalid_signature).is_err());
    }

    #[test]
    fn receipt_validates_optional_required_tests() {
        let expected = binding();
        let base: serde_json::Value =
            serde_json::from_slice(&receipt(expected)).expect("valid JSON");
        let with = |names: serde_json::Value| {
            let mut value = base.clone();
            value["required_tests"] = names;
            serde_json::to_vec(&value).expect("test JSON serializes")
        };
        // Absent remains valid; the fixture's signed shape must not regress.
        assert!(verify_signed(&receipt(expected), expected).is_ok());
        assert!(verify_signed(&with(json!(["adds_pair"])), expected).is_ok());
        assert!(verify_signed(&with(json!(["adds_pair", "regression"])), expected).is_ok());
        assert!(verify_signed(&with(json!([])), expected).is_err());
        let names: Vec<_> = (0..33).map(|i| format!("test_{i}")).collect();
        assert!(!required_tests_valid(Some(&names), 33));
        // binding.passed is 3, so four required tests cannot be covered.
        assert!(verify_signed(&with(json!(["a", "b", "c", "d"])), expected).is_err());
        assert!(verify_signed(&with(json!(["adds_pair", "adds_pair"])), expected).is_err());
        assert!(verify_signed(&with(json!([""])), expected).is_err());
        assert!(verify_signed(&with(json!(["   "])), expected).is_err());
    }

    #[test]
    fn receipt_classifies_each_signed_rejection_reason_distinctly() {
        let expected = binding();
        let bytes = receipt(expected);
        assert!(verify_signed(&bytes, expected).is_ok());

        let mutate = |key: &str, value: serde_json::Value| {
            let mut value_json: serde_json::Value =
                serde_json::from_slice(&bytes).expect("valid JSON");
            value_json[key] = value;
            serde_json::to_vec(&value_json).expect("test JSON serializes")
        };
        let err_for = |bytes: &[u8], binding: ReceiptBinding<'_>| {
            verify_signed(bytes, binding).expect_err("a mutated receipt must be rejected")
        };

        // Wrong policy: signed under an unaccepted policy schema.
        assert_eq!(
            err_for(&mutate("policy", json!("scarlett-cargo-v0")), expected),
            "Verification receipt policy is not scarlett-cargo-v1"
        );

        // Wrong tree: signed for a different worktree than the one published.
        assert_eq!(
            err_for(&mutate("tree", json!("c".repeat(40))), expected),
            "Verification receipt tree does not match the published tree"
        );

        // Authority: wrong worker, or the independent approval bit unset.
        assert_eq!(
            err_for(&mutate("worker_id", json!("worker-b")), expected),
            "Verification receipt worker approval does not authorize this publication"
        );
        assert_eq!(
            err_for(&mutate("approved", json!(false)), expected),
            "Verification receipt worker approval does not authorize this publication"
        );

        // Signed stale: expired evidence, or evidence fenced by an older
        // generation lease than the current one.
        assert_eq!(
            err_for(&mutate("expires", json!(100)), expected),
            "Verification receipt is signed stale: expired or fenced by a newer generation"
        );
        let superseded = ReceiptBinding {
            generation: 5,
            ..expected
        };
        assert_eq!(
            err_for(&bytes, superseded),
            "Verification receipt is signed stale: expired or fenced by a newer generation"
        );

        // Every other bound field falls into the catch-all mismatch reason.
        for (key, replacement) in [
            ("task_id", json!("task-2")),
            ("base", json!("d".repeat(40))),
            ("branch", json!("workers/other")),
            ("repository", json!("https://example.test/other.git")),
            ("package", json!("other")),
            ("toolchain", json!("stable-2026-11-01")),
            ("artifact_id", json!("artifact-2")),
        ] {
            assert_eq!(
                err_for(&mutate(key, replacement), expected),
                "Verification receipt does not match this publication",
                "{key}"
            );
        }
    }

    #[test]
    fn publish_push_revokes_before_spawn_and_interrupts_a_running_push() {
        let result = publish_push(
            &mut Command::new("/nonexistent"),
            "refs/heads/x",
            &mut || false,
        );
        assert_eq!(
            result,
            Err("No active writable repository binding".to_owned())
        );
        let first = Cell::new(true);
        let result = publish_push(
            &mut Command::new("/usr/bin/sleep").arg("5"),
            "refs/heads/x",
            &mut || first.replace(false),
        );
        assert_eq!(
            result,
            Err("Git push interrupted, verify the remote branch before retrying".to_owned())
        );
    }

    #[test]
    fn publish_race_rejects_moved_target_and_requires_reverification()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = tempfile::tempdir()?;
        let lab_path = lab.path();
        let seed = lab_path.join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        let revision = git_output(&seed, &["rev-parse", "HEAD"])?;
        let bare = lab_path.join("trusted-fixture.git");
        git_output(
            lab_path,
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path is not UTF-8")?,
                bare.to_str().ok_or("bare path is not UTF-8")?,
            ],
        )?;
        let target = "refs/heads/scarlett/race";
        let remote = bare.to_str().ok_or("invalid path")?;
        fs::write(seed.join("value.txt"), "patched\n")?;
        git_output(&seed, &["commit", "-qam", "verified change"])?;
        let commit = git_output(&seed, &["rev-parse", "HEAD"])?;
        let tree = git_output(&seed, &["rev-parse", "HEAD^{tree}"])?;
        let push = || {
            push_verified(
                Command::new("git").current_dir(&seed),
                remote,
                &commit,
                target,
                || true,
            )
        };
        assert!(git_output(&seed, &["ls-remote", remote, target])?.is_empty());
        // A fast-forward would succeed without the exact empty lease.
        git_output(&bare, &["update-ref", target, &revision])?;
        let moved = push().expect_err("a competing creation must win");
        assert!(moved.contains("re-run independent verification"), "{moved}");
        assert_eq!(git_output(&bare, &["rev-parse", target])?, revision);
        git_output(&bare, &["update-ref", "-d", target])?;
        push()?;
        assert_eq!(git_output(&bare, &["rev-parse", target])?, commit);
        assert_eq!(
            git_output(&bare, &["rev-parse", &format!("{target}^")])?,
            revision
        );
        assert_eq!(
            git_output(&bare, &["rev-parse", &format!("{target}^{{tree}}")])?,
            tree
        );
        Ok(())
    }

    struct LoopbackDaemon {
        child: std::process::Child,
    }

    impl Drop for LoopbackDaemon {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Serves `repo` (relative to `lab`) over loopback `git://` and returns its URL.
    fn loopback_remote(
        lab: &Path,
        repo: &str,
    ) -> Result<(LoopbackDaemon, String), Box<dyn std::error::Error>> {
        for _ in 0..8 {
            let port = {
                let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
                listener.local_addr()?.port()
            };
            let mut child = Command::new("git")
                .current_dir(lab)
                .args([
                    "daemon",
                    "--listen=127.0.0.1",
                    &format!("--port={port}"),
                    &format!("--base-path={}", lab.display()),
                    "--export-all",
                    "--enable=receive-pack",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()?;
            let url = format!("git://127.0.0.1:{port}/{repo}");
            let mut ready = false;
            for _ in 0..50 {
                if !matches!(child.try_wait(), Ok(None)) {
                    break;
                }
                ready = Command::new("git")
                    .args(["ls-remote", &url])
                    .output()
                    .map(|out| out.status.success())
                    .unwrap_or(false);
                if ready {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if ready {
                return Ok((LoopbackDaemon { child }, url));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        Err("loopback git daemon never became ready".into())
    }

    /// Commits a candidate patch with pinned dates so two same-base candidates
    /// produce distinct commit hashes.
    fn candidate_commit(
        seed: &Path,
        name: &str,
        date: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        fs::write(seed.join("value.txt"), format!("{name}\n"))?;
        let status = Command::new("git")
            .current_dir(seed)
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date)
            .args(["commit", "-qam", name])
            .status()?;
        if !status.success() {
            return Err(format!("candidate commit {name} failed").into());
        }
        git_output(seed, &["rev-parse", "HEAD"])
    }

    #[allow(clippy::too_many_arguments)]
    fn race_binding<'a>(
        remote: &'a str,
        expected_head: &'a str,
        tree: &'a str,
        artifact: &'a str,
        generation: u64,
    ) -> ReceiptBinding<'a> {
        ReceiptBinding {
            task_id: "task-1",
            generation,
            worker_id: "worker-a",
            tree,
            base: expected_head,
            branch: "workers/change-1",
            repository: remote,
            package: "scarlett",
            passed: 3,
            toolchain: "stable-2026-12-01",
            artifact_id: artifact,
            public_key: &[0; 32],
            signature: &[0; 64],
            now: 100,
        }
    }

    #[test]
    fn loopback_race_elects_one_winner_and_blocks_the_stale_candidate_until_new_evidence()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = tempfile::tempdir()?;
        let lab_path = lab.path();
        let seed = lab_path.join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        let expected_head = git_output(&seed, &["rev-parse", "HEAD"])?;
        let bare = lab_path.join("trusted-fixture.git");
        git_output(
            lab_path,
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path is not UTF-8")?,
                bare.to_str().ok_or("bare path is not UTF-8")?,
            ],
        )?;
        let (_daemon, remote) = loopback_remote(lab_path, "trusted-fixture.git")?;

        // Two verified candidates, both built on the same expected head, with
        // distinct commits.
        let candidate_a = candidate_commit(&seed, "candidate-a", "@1700000000 +0000")?;
        let tree_a = git_output(&seed, &["rev-parse", "HEAD^{tree}"])?;
        git_output(&seed, &["reset", "-q", "--hard", &expected_head])?;
        let candidate_b = candidate_commit(&seed, "candidate-b", "@1700000001 +0000")?;
        let tree_b = git_output(&seed, &["rev-parse", "HEAD^{tree}"])?;
        assert_ne!(candidate_a, candidate_b);
        assert_ne!(tree_a, tree_b);

        let binding_a = race_binding(&remote, &expected_head, &tree_a, "artifact-a", 4);
        let binding_b = race_binding(&remote, &expected_head, &tree_b, "artifact-b", 4);
        let evidence_a = receipt(binding_a);
        let evidence_b = receipt(binding_b);
        // Both candidates verified against the same expected head before racing.
        assert!(verify_signed(&evidence_a, binding_a).is_ok());
        assert!(verify_signed(&evidence_b, binding_b).is_ok());

        let target = "refs/heads/scarlett/loopback-race";
        let push = |commit: &str, target: &str| {
            push_verified(
                Command::new("git").current_dir(&seed),
                &remote,
                commit,
                target,
                || true,
            )
        };
        assert!(git_output(&seed, &["ls-remote", &remote, target])?.is_empty());

        // Exactly one candidate wins the race for the empty target.
        push(&candidate_a, target)?;
        assert_eq!(
            git_output(&seed, &["ls-remote", &remote, target])?,
            format!("{candidate_a}\t{target}")
        );

        // The losing candidate's verified push is blocked as stale; the winner's
        // head must not move.
        let stale = push(&candidate_b, target).expect_err("the losing candidate must be blocked");
        assert!(stale.contains("re-run independent verification"), "{stale}");
        assert_eq!(
            git_output(&seed, &["ls-remote", &remote, target])?,
            format!("{candidate_a}\t{target}")
        );

        // The stale evidence cannot be replayed after the generation advanced.
        let replayed_binding = ReceiptBinding {
            generation: 5,
            ..binding_b
        };
        assert!(verify_signed(&evidence_b, replayed_binding).is_err());

        // The loser's work is rematerialized on top of the winner, preserving A:
        // a new commit whose Git parent is the winner's commit, with a new tree.
        git_output(&seed, &["reset", "-q", "--hard", &candidate_a])?;
        let rebased = candidate_commit(&seed, "candidate-b-rebased", "@1700000002 +0000")?;
        let tree_rebased = git_output(&seed, &["rev-parse", "HEAD^{tree}"])?;
        assert_eq!(git_output(&seed, &["rev-parse", "HEAD^"])?, candidate_a);
        assert_ne!(tree_rebased, tree_b);
        assert_ne!(tree_rebased, tree_a);
        assert_eq!(
            git_output(&bare, &["rev-parse", target])?,
            candidate_a,
            "rematerializing the loser must preserve the winner"
        );

        // The previous receipt binds the old tree and base; it cannot approve
        // the rematerialized candidate.
        let stale_binding = race_binding(&remote, &candidate_a, &tree_rebased, "artifact-b", 5);
        assert!(verify_signed(&evidence_b, stale_binding).is_err());

        // Fresh evidence for the new tree and base verifies, and the retry
        // publishes only on a fresh allowed ref, never over the winner.
        let fresh_binding = race_binding(
            &remote,
            &candidate_a,
            &tree_rebased,
            "artifact-b-rebased",
            5,
        );
        let fresh_evidence = receipt(fresh_binding);
        assert!(verify_signed(&fresh_evidence, fresh_binding).is_ok());
        let retry_target = "refs/heads/scarlett/loopback-race-2";
        assert!(git_output(&seed, &["ls-remote", &remote, retry_target])?.is_empty());
        push(&rebased, retry_target)?;
        assert_eq!(
            git_output(&seed, &["ls-remote", &remote, retry_target])?,
            format!("{rebased}\t{retry_target}")
        );
        assert_eq!(git_output(&bare, &["rev-parse", target])?, candidate_a);
        assert_eq!(git_output(&bare, &["rev-parse", retry_target])?, rebased);
        // Actual Git history: the published rematerialized commit's parent is
        // the winner, whose own parent is still the expected head.
        assert_eq!(
            git_output(&bare, &["rev-parse", &format!("{retry_target}^")])?,
            candidate_a
        );
        assert_eq!(
            git_output(&bare, &["show", &format!("{retry_target}:value.txt")])?,
            "candidate-b-rebased"
        );
        assert_eq!(
            git_output(&bare, &["rev-parse", &format!("{target}^")])?,
            expected_head
        );
        Ok(())
    }

    fn git_output(cwd: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        let output = Command::new("git").current_dir(cwd).args(args).output()?;
        if !output.status.success() {
            return Err(format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn seed_race_repo(seed: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let run = |args: &[&str]| -> Result<(), Box<dyn std::error::Error>> {
            let status = Command::new("git").current_dir(seed).args(args).status()?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("git {} failed", args.join(" ")).into())
            }
        };
        run(&["init", "-q", "."])?;
        run(&["config", "user.name", "Race Fixture"])?;
        run(&["config", "user.email", "race@example.invalid"])?;
        fs::write(seed.join("value.txt"), "pinned\n")?;
        run(&["add", "value.txt"])?;
        run(&["commit", "-qm", "race seed"])?;
        Ok(())
    }
}
