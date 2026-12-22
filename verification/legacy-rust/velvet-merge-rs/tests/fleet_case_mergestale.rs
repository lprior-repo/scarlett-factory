use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT_ID: &str = "25f2524e-439f-4a78-b524-c13801228534";
const PR_NUMBER: &str = "7";
const PR_BRANCH: &str = "feat/stale-approval";
const TARGET: &str = "offline-fixture/velvet-merge";

const TOOL_SOURCE: &str = r#"
use std::env;
use std::fs;
use std::path::Path;
use std::process::{Command, exit};

fn git_text(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok().map(|text| text.trim().to_owned())
}

fn main() {
    let Some(tool) = env::args().next().and_then(|arg| {
        Path::new(&arg).file_name().map(|name| name.to_string_lossy().into_owned())
    }) else {
        exit(2);
    };
    match tool.as_str() {
        "gh" => {
            let Some(path) = env::var_os("SCARLETT_TEST_PR_JSON") else { exit(2) };
            match fs::read_to_string(path) {
                Ok(text) => print!("{text}"),
                Err(_) => exit(2),
            }
        }
        "moon" => {
            let count_path = env::var_os("SCARLETT_TEST_GATE_COUNT");
            if let Some(path) = &count_path {
                let count = match fs::read_to_string(path) {
                    Ok(text) => match text.trim().parse::<u64>() {
                        Ok(count) => count.saturating_add(1),
                        Err(_) => 1,
                    },
                    Err(_) => 1,
                };
                if fs::write(path, format!("{count}\n")).is_err() { exit(2) }
            }
            let (bare, head, pr_json, updated, event_path, observation_path) = match (
                env::var_os("SCARLETT_TEST_BARE"),
                env::var_os("SCARLETT_TEST_MOVED_HEAD"),
                env::var_os("SCARLETT_TEST_PR_JSON"),
                env::var_os("SCARLETT_TEST_UPDATED_PR_JSON"),
                env::var_os("SCARLETT_TEST_GATE_EVENT"),
                env::var_os("SCARLETT_TEST_GATE_OBSERVATION"),
            ) {
                (Some(bare), Some(head), Some(pr_json), Some(updated), Some(event_path), Some(observation_path)) => (bare, head, pr_json, updated, event_path, observation_path),
                _ => exit(2),
            };
            let (Some(gate_head), Some(gate_parents), Some(gate_tree)) = (
                git_text(&["rev-parse", "HEAD"]),
                git_text(&["rev-list", "--parents", "-n", "1", "HEAD"]),
                git_text(&["rev-parse", "HEAD^{tree}"]),
            ) else { exit(2) };
            if fs::write(observation_path, format!("{gate_head}\n{gate_parents}\n{gate_tree}\n")).is_err() { exit(2) }
            if env::var("SCARLETT_TEST_GATE_MODE").is_ok_and(|mode| mode == "same_parents") {
                let parents: Vec<_> = gate_parents.split_whitespace().skip(1).collect();
                if parents.len() != 2 { exit(2) }
                let Ok(output) = Command::new("git")
                    .args(["commit-tree", &gate_tree, "-p", parents[0], "-p", parents[1], "-m", "same parents, different gate result"])
                    .output() else { exit(2) };
                if !output.status.success() { exit(2) }
                let Ok(changed_head) = String::from_utf8(output.stdout) else { exit(2) };
                let changed_head = changed_head.trim();
                let Ok(output) = Command::new("git").args(["reset", "--hard", changed_head]).output() else { exit(2) };
                if !output.status.success() { exit(2) }
            } else {
                let moved = head.to_string_lossy();
                let Ok(output) = Command::new("git")
                    .args(["--git-dir"])
                    .arg(&bare)
                    .args(["update-ref", "refs/pull/7/head", &moved])
                    .output() else { exit(2) };
                if !output.status.success() {
                    eprintln!("failed moving fixture pull ref to {}: {}", moved, String::from_utf8_lossy(&output.stderr));
                    exit(2)
                }
                let Ok(updated_json) = fs::read(updated) else { exit(2) };
                if fs::write(pr_json, updated_json).is_err() { exit(2) }
            }
            if fs::write(event_path, b"gate-completed-and-head-moved\n").is_err() { exit(2) }
            if env::var("SCARLETT_TEST_GATE_FAIL").is_ok_and(|value| value == "1") { exit(1) }
        }
        "jj" => {
            let args: Vec<String> = env::args().skip(1).collect();
            if args.first().is_some_and(|arg| arg == "root") {
                match env::current_dir() {
                    Ok(path) => println!("{}", path.display()),
                    Err(_) => exit(2),
                }
            }
        }
        _ => exit(2),
    }
}
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, std::io::Error> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = env::temp_dir().join(format!(
            "scarlett-merge-stale-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root)?;
        Ok(Self(root))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(program: &str, args: &[&str], cwd: &Path) -> Result<Output, std::io::Error> {
    Command::new(program).args(args).current_dir(cwd).output()
}

fn git(cwd: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = run("git", args, cwd)?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn compile_tools(root: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let source = root.join("fixture-tools.rs");
    let binary = root.join("fixture-tool");
    fs::write(&source, TOOL_SOURCE)?;
    let compiler = match env::var_os("RUSTC") {
        Some(compiler) => compiler,
        None => "rustc".into(),
    };
    let output = Command::new(compiler)
        .args(["--edition", "2024", "-o"])
        .arg(&binary)
        .arg(&source)
        .output()?;
    if !output.status.success() {
        return Err(format!("compile fixture tool failed: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    for name in ["gh", "jj", "moon"] {
        fs::hard_link(&binary, bin.join(name))?;
    }
    Ok(bin)
}

fn factory(approved_head: String) -> Result<String, std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let approved_head = approved_head.clone();
    thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(stream) = incoming else { break };
            let mut reader = BufReader::new(stream);
            let mut first_line = String::new();
            if reader.read_line(&mut first_line).is_err() {
                continue;
            }
            loop {
                let mut line = String::new();
                if !matches!(reader.read_line(&mut line), Ok(count) if count != 0 && line != "\r\n") {
                    break;
                }
            }
            let (status, body) = if first_line.contains("GET /web/factory/projects ") {
                (
                    "200 OK",
                    json!({
                        "projects": [{
                            "id": PROJECT_ID,
                            "name": "Offline stale approval case"
                        }]
                    })
                    .to_string(),
                )
            } else if first_line.contains(PROJECT_ID) {
                (
                    "200 OK",
                    json!({
                        "workItems": [json!({
                    "id": "stale-approval-case",
                    "title": "[stale-approval-case] integration fixture",
                    "stages": ["review"],
                    "metadata": {
                        "openPullRequestNumber": 7,
                        "pullRequestHeadSha": approved_head,
                        "reviewVerdict": "approve",
                        "reviewedHeadSha": approved_head,
                        "reviewedPullRequestNumber": 7
                    }
                        })]
                    })
                    .to_string(),
                )
            } else {
                ("200 OK", json!({"workItems": []}).to_string())
            };
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let mut stream = reader.into_inner();
            let _ = stream.write_all(response.as_bytes());
        }
    });
    Ok(format!("http://{address}"))
}

fn configure_git(root: &Path) -> TestResult {
    let bare = root.join("origin.git");
    let seed = root.join("seed");
    let checkout = root.join("checkout");
    fs::create_dir(&seed)?;
    git(root, &["init", "--bare", "--initial-branch=main", "origin.git"])?;
    git(&seed, &["init", "--initial-branch=main"])?;
    git(&seed, &["config", "user.name", "Acceptance Test"])?;
    git(&seed, &["config", "user.email", "acceptance@example.invalid"])?;
    fs::write(seed.join("record.txt"), "main revision\n")?;
    git(&seed, &["add", "record.txt"])?;
    git(&seed, &["commit", "-m", "base revision"])?;
    git(&seed, &["remote", "add", "origin", bare.to_str().ok_or("bare path is not UTF-8")?])?;
    git(&seed, &["push", "origin", "main"])?;
    git(&seed, &["checkout", "-b", PR_BRANCH])?;
    fs::write(seed.join("record.txt"), "approved pull request revision\n")?;
    git(&seed, &["commit", "-am", "approved pull request"])?;
    let approved = git(&seed, &["rev-parse", "HEAD"])?;
    git(&seed, &["push", "origin", &format!("{approved}:refs/pull/7/head")])?;
    git(root, &["clone", bare.to_str().ok_or("bare path is not UTF-8")?, checkout.to_str().ok_or("checkout path is not UTF-8")?])?;
    Ok(())
}

fn run_gate_head_change_case(same_parents: bool, gate_fails: bool) -> TestResult {
    let scratch = Scratch::new()?;
    let root = scratch.path();
    configure_git(root)?;
    let bare = root.join("origin.git");
    let checkout = root.join("checkout");
    let seed = root.join("seed");
    let approved_sha = git(&seed, &["rev-parse", "HEAD"])?;
    fs::write(seed.join("record.txt"), "new unreviewed pull request revision\n")?;
    git(&seed, &["commit", "-am", "unreviewed pull request update"])?;
    let moved_sha = git(&seed, &["rev-parse", "HEAD"])?;
    git(&seed, &["push", "origin", &format!("{moved_sha}:refs/fixture/moved")])?;
    let base_sha = git(&checkout, &["rev-parse", "refs/remotes/origin/main"])?;
    if moved_sha == approved_sha || moved_sha == base_sha {
        return Err("fixture pull request update did not produce a distinct revision".into());
    }
    let bin = compile_tools(root)?;
    let home = root.join("home");
    fs::create_dir(&home)?;
    let state_path = home.join("lane-state.json");
    let config_path = home.join("fleet.json");
    let config = json!({
        "active": true,
        "policy": {
            "globalCap": 4,
            "solLowAutoRatio": 99,
            "budgets": {
                "builds": 4,
                "gpuSlots": 4,
                "memoryBytes": 4294967296u64,
                "diskBytes": 4294967296u64
            }
        },
        "lanes": [{
            "key": "stale-approval",
            "projectName": "Offline stale approval case",
            "projectId": PROJECT_ID,
            "projectPrefix": "stale-approval",
            "modelPrefix": "test-model",
            "repoId": "offline-repository",
            "ownerId": "offline-owner",
            "owner": "acceptance",
            "actor": "acceptance-test",
            "workspaceRoot": root.join("workspace"),
            "checkout": checkout,
            "stateFile": state_path,
            "gpuSlots": 1,
            "maxActive": 1,
            "maxParked": 1,
            "pressure": {
                "lowDiskBytes": 0,
                "lowMemoryBytes": 0,
                "sampleIntervalSecs": 5,
                "maxAgeSecs": 15
            },
            "routes": [{
                "role": "implementer",
                "provider": "ai-deals",
                "model": "auto",
                "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1024, "diskBytes": 1024}
            }],
            "publication": {"target": TARGET, "base": "main"}
        }]
    });
    fs::write(&config_path, serde_json::to_vec(&config)?)?;
    let pr_json = root.join("pr.json");
    let updated_pr_json = root.join("updated-pr.json");
    let original_pr = json!({
        "state": "OPEN",
        "headRefOid": approved_sha,
        "headRefName": PR_BRANCH,
        "baseRefName": "main"
    });
    let moved_pr = json!({
        "state": "OPEN",
        "headRefOid": moved_sha,
        "headRefName": PR_BRANCH,
        "baseRefName": "main"
    });
    fs::write(&pr_json, serde_json::to_vec(&original_pr)?)?;
    fs::write(&updated_pr_json, serde_json::to_vec(&moved_pr)?)?;
    let git_config = root.join("gitconfig");
    fs::write(&git_config, "[user]\n\tname = Acceptance Test\n\temail = acceptance@example.invalid\n")?;
    let (factory_url, helper_path, bare_path, approved_env, moved_env, pr_path, updated_path) = (
        factory(approved_sha.clone())?,
        bin.to_string_lossy().into_owned(),
        bare.to_str().ok_or("bare path is not UTF-8")?.to_owned(),
        approved_sha.clone(),
        moved_sha.clone(),
        pr_json.to_string_lossy().into_owned(),
        updated_pr_json.to_string_lossy().into_owned(),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_velvet-merge"))
        .args(["merge", "--once"])
        .env("HOME", &home)
        .env("PATH", format!("{helper_path}:/usr/bin:/bin"))
        .env("SCARLETT_FLEET_CONFIG", &config_path)
        .env("GIT_CONFIG_GLOBAL", &git_config)
        .env("FACTORY_URL", &factory_url)
        .env("SCARLETT_TEST_BARE", &bare_path)
        .env("SCARLETT_TEST_APPROVED_HEAD", &approved_env)
        .env("SCARLETT_TEST_MOVED_HEAD", &moved_env)
        .env("SCARLETT_TEST_PR_JSON", &pr_path)
        .env("SCARLETT_TEST_UPDATED_PR_JSON", &updated_path)
        .env("SCARLETT_TEST_GATE_COUNT", root.join("gate-count"))
        .env("SCARLETT_TEST_GATE_EVENT", root.join("gate-event"))
        .env("SCARLETT_TEST_GATE_OBSERVATION", root.join("gate-observation"))
        .env("SCARLETT_TEST_GATE_MODE", if same_parents { "same_parents" } else { "pull_head" })
        .env("SCARLETT_TEST_GATE_FAIL", if gate_fails { "1" } else { "0" })
        .current_dir(&checkout)
        .output()?;
    assert!(output.status.success(), "merge --once failed: stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));

    let main_after = git(&checkout, &["--git-dir", bare.to_str().ok_or("bare path is not UTF-8")?, "rev-parse", "refs/heads/main"])?;
    assert_eq!(main_after, base_sha, "stale approval must not publish a merge commit");
    let changed_head = git(&checkout, &["--git-dir", bare.to_str().ok_or("bare path is not UTF-8")?, "rev-parse", "refs/pull/7/head"])?;
    if same_parents {
        assert_eq!(changed_head, approved_sha, "same-parent commit race leaves the approved pull ref unchanged");
    } else {
        assert_eq!(changed_head, moved_sha, "the gate fixture must advance the remote pull ref");
    }

    let merge_state_path = state_path.with_extension("merge.json");
    let state: Value = serde_json::from_slice(&fs::read(&merge_state_path)?)?;
    if gate_fails {
        assert!(state.get("pending").is_none(), "failed gate must clear the unverified pending merge: {state}");
        assert_eq!(state["deferred"][format!("{TARGET}#{PR_NUMBER}@{approved_sha}")], base_sha);
        assert_eq!(fs::read_to_string(root.join("gate-count"))?.trim(), "1");
        assert!(String::from_utf8_lossy(&output.stdout).contains("fails `moon ci`"));
        return Ok(());
    }
    let pending = state.get("pending").ok_or("stale approval pending state missing")?;
    assert_eq!(pending.get("number").and_then(Value::as_str), Some(PR_NUMBER));
    assert_eq!(pending.get("head").and_then(Value::as_str), Some(approved_sha.as_str()));
    assert_eq!(pending.get("base").and_then(Value::as_str), Some("main"));
    assert_eq!(pending.get("base_sha").and_then(Value::as_str), Some(base_sha.as_str()));
    assert_eq!(pending.get("attempts").and_then(Value::as_u64), Some(1));
    assert_eq!(pending.get("merge_sha").and_then(Value::as_str), Some(""), "stale approval must leave the verified merge SHA empty");
    assert_eq!(fs::read_to_string(root.join("gate-count"))?.trim(), "1", "stale detection follows exactly one completed gate");
    assert_eq!(fs::read_to_string(root.join("gate-event"))?, "gate-completed-and-head-moved\n", "staleness is injected inside the gate after the candidate has been tested");
    let target_hex: String = TARGET.bytes().map(|byte| format!("{byte:02x}")).collect();
    let merge_workspace = checkout
        .parent()
        .ok_or("checkout has no parent")?
        .join(".scarlett-merge")
        .join(target_hex);
    let merged_revision = git(&merge_workspace, &["rev-parse", "HEAD"])?;
    let post_gate_base = git(&merge_workspace, &["rev-parse", "refs/remotes/origin/main"])?;
    assert_eq!(post_gate_base, base_sha, "post-gate base still matches the exact tested base in this head-only race");
    let merge_parents = git(&merge_workspace, &["rev-list", "--parents", "-n", "1", &merged_revision])?;
    let gate_observation = fs::read_to_string(root.join("gate-observation"))?;
    let merged_tree = git(&merge_workspace, &["rev-parse", &format!("{merged_revision}^{{tree}}")])?;
    let approved_tree = git(&seed, &["rev-parse", &format!("{approved_sha}^{{tree}}")])?;
    assert_eq!(merged_tree, approved_tree, "gate-tested merge tree must contain the approved revision, not the unreviewed update");
    let mut gate_lines = gate_observation.lines();
    let tested_revision = gate_lines.next().ok_or("gate did not record its tested revision")?;
    if same_parents {
        assert_ne!(tested_revision, merged_revision, "gate mutation fixture must replace HEAD with another commit");
        let tested_parents = gate_lines.clone().next().ok_or("gate parents missing")?;
        let tested_parent_shas: Vec<_> = tested_parents.split_whitespace().skip(1).collect();
        let merge_parent_shas: Vec<_> = merge_parents.split_whitespace().skip(1).collect();
        assert_eq!(tested_parent_shas, merge_parent_shas, "replacement commit preserves the gate-tested ordered parents");
    } else {
        assert_eq!(tested_revision, merged_revision, "gate must test the staged merge revision");
    }
    let observed_gate_parents = gate_lines.next().ok_or("gate parent observation missing")?;
    if same_parents {
        let observed: Vec<_> = observed_gate_parents.split_whitespace().skip(1).collect();
        let expected: Vec<_> = merge_parents.split_whitespace().skip(1).collect();
        assert_eq!(observed, expected, "moon ci replacement must preserve the original ordered parents");
    } else {
        assert_eq!(observed_gate_parents, merge_parents, "moon ci must see the original base and approved-head parents");
    }
    assert_eq!(gate_lines.next(), Some(merged_tree.as_str()), "moon ci must see the exact tree of the reviewed revision");
    assert_eq!(gate_lines.next(), None, "gate observation contains only the expected identity fields");
    let parents: Vec<_> = merge_parents.split_whitespace().skip(1).collect();
    assert_eq!(parents, [base_sha.as_str(), approved_sha.as_str()], "pending merge must be the exact gate-tested original approval on the original base");
    let merged_tree = git(&merge_workspace, &["rev-parse", &format!("{merged_revision}^{{tree}}")])?;
    let approved_tree = git(&seed, &["rev-parse", &format!("{approved_sha}^{{tree}}")])?;
    assert_eq!(merged_tree, approved_tree, "gate-tested merge tree must contain the approved revision, not the unreviewed update");
    if gate_fails {
        assert!(String::from_utf8_lossy(&output.stdout).contains("fails `moon ci`"));
        return Ok(());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stale_reason = if same_parents { "staged merge changed while checks ran" } else { "approval or base changed while checks ran" };
    assert!(stdout.contains(stale_reason), "expected stale-approval report, got: {stdout}");
    if !same_parents {
        let retry = Command::new(env!("CARGO_BIN_EXE_velvet-merge"))
        .args(["merge", "--once"])
        .env("HOME", &home)
        .env("PATH", format!("{helper_path}:/usr/bin:/bin"))
        .env("SCARLETT_FLEET_CONFIG", &config_path)
        .env("GIT_CONFIG_GLOBAL", &git_config)
        .env("FACTORY_URL", &factory_url)
        .env("SCARLETT_TEST_BARE", &bare_path)
        .env("SCARLETT_TEST_APPROVED_HEAD", &approved_env)
        .env("SCARLETT_TEST_MOVED_HEAD", &moved_env)
        .env("SCARLETT_TEST_PR_JSON", &pr_path)
        .env("SCARLETT_TEST_UPDATED_PR_JSON", &updated_path)
        .env("SCARLETT_TEST_GATE_COUNT", root.join("gate-count"))
        .env("SCARLETT_TEST_GATE_EVENT", root.join("gate-event"))
        .env("SCARLETT_TEST_GATE_OBSERVATION", root.join("gate-observation"))
        .current_dir(&checkout)
        .output()?;
    assert!(retry.status.success(), "unchanged stale retry failed: {}", String::from_utf8_lossy(&retry.stderr));
    let retry_state: Value = serde_json::from_slice(&fs::read(&merge_state_path)?)?;
    assert_eq!(retry_state, state, "an unchanged stale retry must retain the original pending identity and not consume another gate attempt");
    let main_after_retry = git(&checkout, &["--git-dir", bare.to_str().ok_or("bare path is not UTF-8")?, "rev-parse", "refs/heads/main"])?;
    assert_eq!(main_after_retry, base_sha, "an unchanged stale retry must not publish");
    assert_eq!(fs::read_to_string(root.join("gate-count"))?.trim(), "1", "retrying the same stale identity must not rerun the gate");
    }
    Ok(())
}

#[test]
fn changed_gate_commit_with_same_parents_is_not_published() -> TestResult {
    run_gate_head_change_case(true, false)
}

#[test]
fn moved_approved_head_during_gate_remains_pending_without_pushing() -> TestResult {
    run_gate_head_change_case(false, false)
}

#[test]
fn failed_configured_gate_clears_unverified_pending_merge() -> TestResult {
    run_gate_head_change_case(false, true)
}
