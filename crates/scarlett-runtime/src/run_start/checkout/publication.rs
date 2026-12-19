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
    #[serde(default)]
    required_tests: Option<Vec<String>>,
}

pub(super) fn verify_receipt(bytes: &[u8], binding: ReceiptBinding<'_>) -> Result<(), String> {
    UnparsedPublicKey::new(&ED25519, binding.public_key)
        .verify(bytes, binding.signature)
        .map_err(|_| "Independent receipt signature is invalid")?;
    let receipt: Receipt = serde_json::from_slice(bytes).map_err(|_| "Invalid receipt JSON")?;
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
        Ok(())
    } else {
        Err("Verification receipt does not match this publication".into())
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
