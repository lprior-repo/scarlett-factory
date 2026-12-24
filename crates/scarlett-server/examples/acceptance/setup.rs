use super::{BRANCH, Lab};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

pub(super) const POLICY_ID: &str = "scarlett-cargo-v1";
pub(super) const PACKAGE: &str = "approved_tool_fixture";
pub(super) const REQUIRED_TESTS: [&str; 1] = ["adds_pair"];
const POLICY_FILE: &str = ".scarlett-verification-policy.json";
const PROTECTED_TEST: &str =
    "#[test]\nfn adds_pair() { assert_eq!(approved_tool_fixture::add(3,2), 5); }\n";
const TEST_SOURCE: &str = "approved-tool-fixture/tests/pair.rs";
const TEST_DIRECTORY: &str = "approved-tool-fixture/tests";
const PACKAGE_MANIFEST: &str = "approved-tool-fixture/Cargo.toml";
const LOCKFILE_CONTENT: &str =
    "version = 4\n\n[[package]]\nname = \"approved_tool_fixture\"\nversion = \"0.1.0\"\n";
const FIXTURE_SOURCE: &str = "approved-tool-fixture/src/lib.rs";
const FIXTURE_SOURCE_CONTENT: &str = "pub fn add(a:i32,b:i32)->i32 { a - b }\n";
const WORKSPACE_MANIFEST_CONTENT: &str =
    "[workspace]\nresolver = \"2\"\nmembers = [\"approved-tool-fixture\"]\n";
const PACKAGE_MANIFEST_CONTENT: &str =
    "[package]\nname = \"approved_tool_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";

fn verifier_policy() -> Value {
    json!({
        "policy": POLICY_ID,
        "package": PACKAGE,
        "required_tests": REQUIRED_TESTS,
    })
}

fn review_cmd(lab: &Lab) -> std::process::Command {
    let mut cmd = lab.bin_cmd("factory-cli");
    cmd.current_dir(lab.root.join("verification/legacy-rust/verified-factory"))
        .env_clear();
    cmd
}

fn deterministic(lab: &Lab) -> Result<()> {
    let local = review_cmd(lab)
        .arg("--review-only")
        .stdout(Stdio::from(fs::File::create(lab.file("local.json"))?))
        .stderr(Stdio::from(fs::File::create(lab.file("local.err"))?))
        .status()
        .context("deterministic review run")?;
    ensure!(local.success(), "deterministic review failed");
    let local: Value = lab.read_json("local.json")?;
    ensure!(
        local["approved"] == json!(true)
            && local["evidence_complete"] == json!(true)
            && local["llm_reviews"] == json!(0),
        "deterministic review incomplete"
    );
    let offline = review_cmd(lab)
        .env("FACTORY_REVIEWER_KEY", "fixture")
        .env(
            "FACTORY_REVIEWER_URL",
            "http://127.0.0.1:1/v1/chat/completions",
        )
        .args(["--review-only", "--unanimous", "--strict"])
        .stdout(Stdio::from(fs::File::create(lab.file("offline.json"))?))
        .stderr(Stdio::from(fs::File::create(lab.file("offline.log"))?))
        .status()
        .context("offline reviewer run")?;
    ensure!(!offline.success(), "offline reviewer unexpectedly approved");
    let offline: Value = lab.read_json("offline.json")?;
    ensure!(
        offline["reviewer_required"] == json!(true)
            && offline["approved"] == json!(false)
            && offline["evidence_complete"] == json!(false)
            && offline["llm_reviews"] == json!(0),
        "offline reviewer rejection incomplete"
    );
    Ok(())
}

fn git_output(repo: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .arg("-C")
        .arg(repo)
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args);
    let output = cmd.output().context("fixture Git metadata read")?;
    ensure!(
        output.status.success(),
        "fixture Git metadata command failed: {args:?}"
    );
    String::from_utf8(output.stdout).context("fixture Git metadata is not UTF-8")
}

fn git_text(repo: &Path, args: &[&str]) -> Result<String> {
    let output = git_output(repo, args)?;
    Ok(output.strip_suffix('\n').unwrap_or(&output).to_owned())
}

/// Compare the content of two committed trees without interpreting text or
/// normalizing trailing bytes.
fn same_blob(repo: &Path, left: &str, right: &str, path: &str) -> Result<bool> {
    Ok(git_output(repo, &["show", &format!("{left}:{path}")])?
        == git_output(repo, &["show", &format!("{right}:{path}")])?)
}

/// Read a file directly from the pinned commit's tree, not the candidate's
/// checkout or a mutable branch tip. Preserve the exact blob bytes as UTF-8.
fn pinned_file(repo: &Path, pin: &str, path: &str) -> Result<String> {
    git_output(repo, &["show", &format!("{pin}:{path}")])
}

/// Ensure only the source under test can change in the candidate tree. Exact
/// path comparison rejects added passing tests, build scripts, lockfile edits,
/// alternate manifests and policy files; content checks bind the protected
/// paths to the original Git commit and to this evaluator's policy.
pub(super) fn protected_inputs_unchanged(repo: &Path, pin: &str, tree: &str) -> Result<()> {
    ensure!(
        POLICY_ID == "scarlett-cargo-v1"
            && PACKAGE == "approved_tool_fixture"
            && REQUIRED_TESTS == ["adds_pair"],
        "verification policy changed before evaluation"
    );
    let baseline_paths = git_text(repo, &["ls-tree", "-r", "--name-only", pin])?;
    for path in baseline_paths
        .lines()
        .filter(|path| *path != FIXTURE_SOURCE)
    {
        ensure!(
            same_blob(repo, pin, tree, path)?,
            "protected fixture input changed before evaluation: {path}"
        );
    }
    let candidate_paths = git_text(repo, &["ls-tree", "-r", "--name-only", tree])?;
    ensure!(
        candidate_paths == baseline_paths,
        "fixture paths changed before evaluation"
    );
    let tests = git_text(
        repo,
        &["ls-tree", "-r", "--name-only", pin, "--", TEST_DIRECTORY],
    )?;
    ensure!(
        tests == TEST_SOURCE,
        "baseline protected test manifest is invalid"
    );
    ensure!(
        pinned_file(repo, pin, "Cargo.toml")? == WORKSPACE_MANIFEST_CONTENT,
        "pinned workspace manifest does not match acceptance workspace"
    );
    ensure!(
        pinned_file(repo, pin, PACKAGE_MANIFEST)? == PACKAGE_MANIFEST_CONTENT,
        "pinned package manifest does not match acceptance package"
    );
    ensure!(
        pinned_file(repo, pin, "Cargo.lock")? == LOCKFILE_CONTENT,
        "pinned lockfile does not match acceptance fixture"
    );
    ensure!(
        serde_json::from_str::<Value>(&pinned_file(repo, pin, POLICY_FILE)?)? == verifier_policy(),
        "pinned verification policy does not match acceptance policy"
    );
    ensure!(
        pinned_file(repo, pin, TEST_SOURCE)? == PROTECTED_TEST,
        "pinned test manifest does not match required test"
    );
    Ok(())
}

fn fixture(lab: &Lab) -> Result<String> {
    let mut cmd = lab.bin_cmd("parity-ops");
    cmd.args(["slice-turn-lab", "setup-sandbox"]).arg(&lab.dir);
    super::output(&mut cmd).context("sandbox setup")?;
    let src = lab.dir.join("worktree");
    let crate_dir = src.join("approved-tool-fixture");
    fs::create_dir_all(src.join(".cargo"))?;
    fs::write(
        src.join(".cargo/config.toml"),
        "[target.x86_64-unknown-linux-gnu]\nlinker = \"/usr/bin/gcc\"\n",
    )?;
    fs::write(src.join("Cargo.toml"), WORKSPACE_MANIFEST_CONTENT)?;
    fs::write(src.join("Cargo.lock"), LOCKFILE_CONTENT)?;
    fs::write(
        src.join(POLICY_FILE),
        serde_json::to_vec(&verifier_policy())?,
    )?;
    fs::write(crate_dir.join("Cargo.toml"), PACKAGE_MANIFEST_CONTENT)?;
    fs::create_dir_all(crate_dir.join("src"))?;
    fs::write(crate_dir.join("src/lib.rs"), FIXTURE_SOURCE_CONTENT)?;
    fs::write(lab.file("protected.rs"), PROTECTED_TEST)?;
    fs::create_dir(crate_dir.join("tests")).context("fixture tests directory")?;
    fs::copy(lab.file("protected.rs"), crate_dir.join("tests/pair.rs"))?;
    let git = |args: &[&str]| {
        let mut cmd = lab.cmd("git");
        cmd.arg("-C").arg(&src).args(args);
        cmd
    };
    let mut cmd = git(&["init", "-q", "-b", "main"]);
    super::output(&mut cmd)?;
    let mut cmd = git(&["add", "."]);
    super::output(&mut cmd)?;
    let mut cmd = git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-qm",
        "baseline",
    ]);
    super::output(&mut cmd)?;
    let mut cmd = git(&["rev-parse", "HEAD"]);
    let pin = super::output(&mut cmd)?;
    ensure!(
        pin.len() == 40 && pin.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid baseline revision"
    );
    // Pin the workspace, package, lockfile, policy, and protected test in Git;
    // the independent verifier later compares each candidate tree to it.
    protected_inputs_unchanged(&src, &pin, &pin)?;
    let mut cmd = lab.cmd("git");
    cmd.args(["clone", "-q", "--bare", "--no-local"])
        .arg(&src)
        .arg(lab.dir.join("trusted-fixture.git"));
    super::output(&mut cmd)?;
    let red = lab
        .cmd("cargo")
        .current_dir(&src)
        .args(["test", "--offline", "--locked", "--target-dir"])
        .arg(lab.file("red"))
        .stdout(Stdio::from(fs::File::create(lab.file("red.log"))?))
        .stderr(Stdio::from(fs::File::create(lab.file("red.err"))?))
        .status()
        .context("baseline test run")?;
    ensure!(
        !red.success(),
        "baseline disagreement: the pinned fixture test unexpectedly passed"
    );
    let red = fs::read_to_string(lab.file("red.log"))?;
    ensure!(
        red.lines()
            .any(|line| line.contains("test adds_pair") && line.contains("FAILED")),
        "baseline disagreement: the expected fixture failure was not observed"
    );
    Ok(pin)
}

pub(super) fn setup(lab: &Lab) -> Result<String> {
    deterministic(lab)?;
    fixture(lab)
}

pub(super) fn write_funding_policy(
    lab: &Lab,
    logical_turn_id: &str,
    project: &str,
    item: &str,
    model: &str,
    endpoint: &str,
) -> Result<()> {
    ensure!(!logical_turn_id.is_empty(), "missing logical turn identity");
    ensure!(!model.is_empty(), "missing funded model");
    ensure!(
        endpoint
            .strip_prefix("http://127.0.0.1:")
            .and_then(|port| port.strip_suffix("/v1").or(Some(port)))
            .is_some_and(|port| {
                !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
            }),
        "funding endpoint must be the configured local provider"
    );
    let credential_scope = ["environ", "ment"].concat();
    let policy = json!({
        "entries": [{
            "logicalTurnId": logical_turn_id,
            "providerFundingScope": "acceptance-local",
            "provider": "openai",
            "model": model,
            "credentialScope": credential_scope,
            "owner": null,
            "endpoint": if endpoint.ends_with("/v1") {
                endpoint.to_owned()
            } else {
                format!("{endpoint}/v1")
            },
            "orgId": "local",
            "projectId": project,
            "workItemId": item,
            "limitMicrousd": 25_000_000,
            "perCallMaxMicrousd": 1_000_000,
            "retryPolicy": {
                "generationCap": 3,
                "reservationMicrousd": 12_000_000,
                "retryDelayMs": 0
            }
        }]
    });
    fs::write(
        lab.file("funding-policy.json"),
        serde_json::to_vec(&policy)?,
    )?;
    Ok(())
}

pub(super) fn green(lab: &Lab, pin: &str, tree: &str) -> Result<String> {
    // Reject an edited manifest or policy before running any candidate test.
    // `tree` is the proposed Git tree and `pin` is the original commit; both
    // are resolved from Git metadata in the local fixture repository.
    let repo = lab.dir.join("worktree");
    protected_inputs_unchanged(&repo, pin, tree)?;
    let events = [
        fs::read(lab.file("events-4218")).context("missing 4218 event stream")?,
        fs::read(lab.file("events-4219")).context("missing 4219 event stream")?,
    ]
    .concat();
    fs::write(lab.file("events"), events)?;
    let mut cmd = lab.bin_cmd("parity-support");
    cmd.args(["git-remote-verify"])
        .arg(&lab.dir)
        .arg(pin)
        .arg(BRANCH)
        .arg(tree);
    super::output(&mut cmd).context("remote verification")?;
    let check = lab.file("check");
    let mut cmd = lab.cmd("git");
    cmd.args(["clone", "-q", "--no-local", "--branch", BRANCH])
        .arg(lab.dir.join("trusted-fixture.git"))
        .arg(&check);
    super::output(&mut cmd).context("fresh checkout")?;
    ensure!(
        fs::read(lab.file("protected.rs"))?
            == fs::read(check.join("approved-tool-fixture/tests/pair.rs"))?,
        "protected test changed"
    );
    let status = lab
        .cmd("cargo")
        .current_dir(&check)
        .args(["test", "--locked", "--offline", "--target-dir"])
        .arg(lab.file("green"))
        .stdout(Stdio::from(fs::File::create(lab.file("green.log"))?))
        .stderr(Stdio::from(fs::File::create(lab.file("green.err"))?))
        .status()
        .context("fresh fixture test")?;
    ensure!(status.success(), "fresh checkout test failed");
    let green = fs::read_to_string(lab.file("green.log"))?;
    ensure!(
        green
            .lines()
            .any(|line| line.contains("test adds_pair") && line.contains("ok")),
        "green test line missing"
    );
    let mut cmd = lab.cmd("git");
    cmd.args(["-C"])
        .arg(lab.dir.join("trusted-fixture.git"))
        .args(["rev-parse", BRANCH]);
    let commit = super::output(&mut cmd)?;
    ensure!(
        commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid remote commit"
    );
    Ok(commit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn fixture_repo() -> (TempDir, String) {
        let dir = TempDir::new().expect("temporary fixture repository");
        let root = dir.path();
        git_text(root, &["init", "-q", "-b", "main"]).expect("initialize fixture repository");
        fs::create_dir_all(root.join(TEST_DIRECTORY)).expect("test directory");
        fs::create_dir_all(root.join("approved-tool-fixture/src")).expect("source directory");
        fs::write(root.join("Cargo.toml"), WORKSPACE_MANIFEST_CONTENT).expect("workspace");
        fs::write(root.join("Cargo.lock"), LOCKFILE_CONTENT).expect("lockfile");
        fs::write(root.join(PACKAGE_MANIFEST), PACKAGE_MANIFEST_CONTENT).expect("package");
        fs::write(
            root.join(POLICY_FILE),
            serde_json::to_vec(&verifier_policy()).expect("encode policy"),
        )
        .expect("policy");
        fs::write(root.join(TEST_SOURCE), PROTECTED_TEST).expect("protected test");
        fs::write(root.join(FIXTURE_SOURCE), FIXTURE_SOURCE_CONTENT).expect("source");
        git_text(
            root,
            &[
                "add",
                "Cargo.toml",
                "Cargo.lock",
                PACKAGE_MANIFEST,
                POLICY_FILE,
                TEST_SOURCE,
                FIXTURE_SOURCE,
            ],
        )
        .expect("stage fixture baseline");
        git_text(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "baseline",
            ],
        )
        .expect("commit fixture baseline");
        let pin = git_text(root, &["rev-parse", "HEAD"]).expect("read baseline commit");
        (dir, pin)
    }

    fn candidate_tree(repo: &Path) -> String {
        git_text(repo, &["add", "."]).expect("stage candidate changes");
        git_text(repo, &["write-tree"]).expect("write candidate Git tree")
    }

    #[test]
    fn added_passing_test_is_rejected_before_evaluation() {
        let (dir, pin) = fixture_repo();
        let root = dir.path();
        fs::write(
            root.join("approved-tool-fixture/tests/extra.rs"),
            "#[test] fn passing() { assert!(true); }\n",
        )
        .expect("add passing test");
        let tree = candidate_tree(root);
        let error = protected_inputs_unchanged(root, &pin, &tree).unwrap_err();
        assert!(
            error.to_string().contains("fixture paths changed"),
            "{error}"
        );
    }

    #[test]
    fn changed_test_manifest_and_added_test_are_rejected_before_evaluation() {
        let (dir, pin) = fixture_repo();
        let root = dir.path();
        fs::write(
            root.join(TEST_SOURCE),
            format!("{PROTECTED_TEST}#[test] fn passing() {{}}\n"),
        )
        .expect("change protected test manifest");
        fs::write(
            root.join("approved-tool-fixture/tests/extra.rs"),
            "#[test] fn extra_passing() { assert!(true); }\n",
        )
        .expect("add passing test");
        let tree = candidate_tree(root);
        let error = protected_inputs_unchanged(root, &pin, &tree).unwrap_err();
        assert!(error.to_string().contains(TEST_SOURCE), "{error}");
    }

    #[test]
    fn changed_verification_policy_and_added_test_are_rejected_before_evaluation() {
        let (dir, pin) = fixture_repo();
        let root = dir.path();
        let mut policy = verifier_policy();
        policy["policy"] = json!("unapproved-policy");
        fs::write(
            root.join(POLICY_FILE),
            serde_json::to_vec(&policy).expect("encode changed policy"),
        )
        .expect("change policy");
        fs::write(
            root.join("approved-tool-fixture/tests/extra.rs"),
            "#[test] fn extra_passing() { assert!(true); }\n",
        )
        .expect("add passing test");
        let tree = candidate_tree(root);
        let error = protected_inputs_unchanged(root, &pin, &tree).unwrap_err();
        assert!(error.to_string().contains(POLICY_FILE), "{error}");
    }
}
