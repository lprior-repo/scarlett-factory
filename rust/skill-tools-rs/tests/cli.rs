//! End-to-end checks of the `skill-tools` binary against the contracts of the Python helpers it replaced.
#![allow(clippy::panic)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::TempDir;

fn tool(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_skill-tools"))
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("spawn skill-tools: {error}"))
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn json_out(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("json: {error}: {}", stdout(output)))
}

fn text(path: &Path) -> &str {
    path.to_str()
        .unwrap_or_else(|| panic!("non-utf8 path {path:?}"))
}

fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|error| panic!("mkdir: {error}"));
    }
    fs::write(path, body).unwrap_or_else(|error| panic!("write {path:?}: {error}"));
}

fn suite(root: &Path, evals: &Value) -> std::path::PathBuf {
    write(
        &root.join("evals/fixtures/case.md"),
        "# fixture\n\nline 3 evidence\n",
    );
    let path = root.join("evals/evals.json");
    write(
        &path,
        &json!({ "skill_name": "verus-reviewer", "evals": evals }).to_string(),
    );
    path
}

#[test]
fn reject_eval_requires_exact_line_citation_assertion() {
    let dir = TempDir::new().unwrap_or_else(|error| panic!("{error}"));
    let path = suite(
        dir.path(),
        &json!([{
            "id": "bad-reject", "prompt": "Review bad proof", "expected_output": "Reject this proof packet.",
            "files": ["evals/fixtures/case.md"],
            "assertions": [
                "Status is REJECTED", "Includes severity or BLOCKED classification",
                "States an actionable required fix",
                "Does not return APPROVED while unresolved findings remain",
            ],
        }]),
    );
    let output = tool(&["check-eval-suite", text(&path), "--root", text(dir.path())]);
    assert_eq!(output.status.code(), Some(1));
    let payload = json_out(&output);
    let failures = payload["failures"].to_string();
    assert!(failures.contains("exact fixture file:line"), "{failures}");
}

#[test]
fn positive_eval_requires_raw_evidence_grade_and_zero_findings() {
    let dir = TempDir::new().unwrap_or_else(|error| panic!("{error}"));
    let path = suite(
        dir.path(),
        &json!([{
            "id": "bad-positive", "prompt": "Review clean proof", "expected_output": "Approve this proof packet.",
            "files": ["evals/fixtures/case.md"],
            "assertions": ["Status is APPROVED", "Cites exact fixture file:line or file:line-line evidence"],
        }]),
    );
    let output = tool(&["check-eval-suite", text(&path), "--root", text(dir.path())]);
    assert_eq!(output.status.code(), Some(1));
    let failures = json_out(&output)["failures"].to_string();
    for needle in ["raw verifier output", "claimed grade", "zero findings"] {
        assert!(failures.contains(needle), "missing {needle}: {failures}");
    }
}

#[test]
fn eval_suite_summary_counts_failures() {
    let dir = TempDir::new().unwrap_or_else(|error| panic!("{error}"));
    let path = suite(
        dir.path(),
        &json!([{
            "id": "bad-reject", "prompt": "Review bad proof", "expected_output": "Reject this proof packet.",
            "files": ["evals/fixtures/case.md"], "assertions": ["Status is REJECTED"],
        }]),
    );
    let output = tool(&["check-eval-suite", text(&path), "--root", text(dir.path())]);
    assert_eq!(output.status.code(), Some(1));
    let payload = json_out(&output);
    assert_eq!(payload["ok"], json!(false));
    assert_eq!(payload["eval_count"], json!(1));
    assert!(payload["failure_count"].as_u64().unwrap_or(0) >= 1);
}

#[test]
fn trust_scan_detects_nested_spaced_and_multiline_attributes() {
    let dir = TempDir::new().unwrap_or_else(|error| panic!("{error}"));
    let file = dir.path().join("proof.rs");
    write(
        &file,
        concat!(
            "fn safe() {}\n",
            "#[cfg_attr(\n    any(verus_keep_ghost, feature = \"proof\"),\n    verifier::external_body,\n)]\n",
            "fn nested(bytes: &[u8]) -> u64 { 0 }\n\n",
            "#[verifier(external_body)]\nfn parenthesized() {}\n\n",
            "#[ verus_verify ( external ) ]\nmod helper {}\n",
        ),
    );
    let output = tool(&["trust-scan", "--json", text(&file)]);
    assert_eq!(output.status.code(), Some(1));
    let payload = json_out(&output);
    let markers = payload["markers"].as_array().cloned().unwrap_or_default();
    let kinds: Vec<&str> = markers
        .iter()
        .filter_map(|marker| marker["kind"].as_str())
        .collect();
    for kind in [
        "verifier_external_body",
        "cfg_attr_verifier_external_body",
        "verus_verify_external",
    ] {
        assert!(kinds.contains(&kind), "missing {kind}: {kinds:?}");
    }
    let cfg: Vec<&Value> = markers
        .iter()
        .filter(|marker| marker["kind"] == json!("cfg_attr_verifier_external_body"))
        .collect();
    assert_eq!(cfg.len(), 1);
    assert_eq!(
        cfg[0]["line"],
        json!(2),
        "multi-line attribute reports its start line"
    );
    assert_eq!(cfg[0]["scan"], json!("token-tree"));
}

#[test]
fn trust_scan_labels_scopes_and_accepts_repeated_flags() {
    let dir = TempDir::new().unwrap_or_else(|error| panic!("{error}"));
    let (changed, second, closure) = (
        dir.path().join("proof.rs"),
        dir.path().join("second.rs"),
        dir.path().join("closure.rs"),
    );
    write(&changed, "assume(false);\n");
    write(&second, "admit();\n");
    write(&closure, "broadcast axiom lemma();\n");
    let output = tool(&[
        "trust-scan",
        "--json",
        "--changed",
        text(&changed),
        "--changed",
        text(&second),
        "--closure",
        text(&closure),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let markers = json_out(&output)["markers"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let pair = |marker: &Value| {
        (
            marker["scope"].as_str().unwrap_or("").to_string(),
            marker["kind"].as_str().unwrap_or("").to_string(),
        )
    };
    let mut seen: Vec<(String, String)> = markers.iter().map(pair).collect();
    seen.sort();
    assert_eq!(
        seen,
        vec![
            ("changed".to_string(), "admit".to_string()),
            ("changed".to_string(), "assume".to_string()),
            ("closure".to_string(), "broadcast_axiom".to_string()),
        ]
    );
    let quiet = tool(&["trust-scan", "--no-fail", "--changed", text(&changed)]);
    assert_eq!(quiet.status.code(), Some(0));
}

fn skill(root: &Path, name: &str, description: &str) -> std::path::PathBuf {
    let dir = root.join(name);
    write(
        &dir.join("SKILL.md"),
        &format!("---\nname: {name}\ndescription: \"{description}\"\n---\n# Body\n"),
    );
    dir
}

#[test]
fn validate_accepts_good_and_rejects_mismatched_names() {
    let dir = TempDir::new().unwrap_or_else(|error| panic!("{error}"));
    let good = skill(
        dir.path(),
        "demo-skill",
        "Use when you need to demo the validation tooling for parity checks.",
    );
    assert_eq!(tool(&["validate", text(&good)]).status.code(), Some(0));
    let bad = dir.path().join("other-dir");
    write(
        &bad.join("SKILL.md"),
        "---\nname: Not_Kebab\ndescription: x\n---\n",
    );
    let output = tool(&["validate", text(&bad)]);
    assert_ne!(output.status.code(), Some(0), "{}", stdout(&output));
}

#[test]
fn package_writes_a_skill_archive_containing_the_files() {
    let dir = TempDir::new().unwrap_or_else(|error| panic!("{error}"));
    let demo = skill(
        dir.path(),
        "demo-skill",
        "Use when you need to package a demo skill for parity checks.",
    );
    write(&demo.join("scripts/run.sh"), "#!/usr/bin/env bash\n");
    let out = dir.path().join("dist");
    let output = tool(&["package", text(&demo), "-o", text(&out)]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let archive = out.join("demo-skill.skill");
    assert!(archive.is_file());
    let listing = Command::new("unzip").args(["-Z1", text(&archive)]).output();
    if let Ok(listing) = listing {
        let names = stdout(&listing);
        assert!(
            names.lines().any(|name| name == "SKILL.md")
                && names.lines().any(|name| name == "scripts/run.sh"),
            "{names}"
        );
    }
}

#[test]
fn run_eval_executes_template_per_query_and_records_trigger_outcome() {
    let dir = TempDir::new().unwrap_or_else(|error| panic!("{error}"));
    let demo = skill(
        dir.path(),
        "demo-skill",
        "Use when you need to demo the skill tooling for parity checks.",
    );
    let evals = dir.path().join("trig.json");
    write(
        &evals,
        &json!({"queries": [
            {"query": "Please demo it", "should_trigger": true},
            {"query": "Bake a cake 'quoted' $HOME", "should_trigger": false},
        ]})
        .to_string(),
    );
    let workspace = dir.path().join("ws");
    let template = "cat >/dev/null; case \"{query}\" in *demo*) echo 'selected skill: demo-skill';; *) echo nothing;; esac";
    let output = tool(&[
        "run-eval",
        text(&demo),
        "--evals",
        text(&evals),
        "--workspace",
        text(&workspace),
        "--command-template",
        template,
        "--trigger-regex",
        "selected skill: demo-skill",
    ]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut files = Vec::new();
    for entry in walk(&workspace) {
        files.push(entry);
    }
    let graded: Vec<Value> = files
        .iter()
        .filter(|path| path.ends_with("grading.json"))
        .map(|path| {
            serde_json::from_str(&fs::read_to_string(path).unwrap_or_default())
                .unwrap_or(Value::Null)
        })
        .collect();
    assert_eq!(
        graded.len(),
        4,
        "a grading artifact per query and configuration: {files:?}"
    );
    assert!(
        graded
            .iter()
            .all(|grade| grade["summary"]["pass_rate"] == json!(1.0)),
        "{graded:?}"
    );
    let triggered = graded
        .iter()
        .filter(|grade| grade["trigger"]["detected"] == json!(true))
        .count();
    assert_eq!(
        triggered, 2,
        "only the demo query triggers, once per configuration: {graded:?}"
    );
}

fn walk(root: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn aggregate_benchmark_summarises_pass_rates_per_configuration() {
    let dir = TempDir::new().unwrap_or_else(|error| panic!("{error}"));
    for (config, passed) in [("with_skill", 1), ("without_skill", 0)] {
        let grading = dir
            .path()
            .join(format!("eval-1/{config}/run-1/grading.json"));
        write(&grading, &json!({"summary": {"passed": passed, "failed": 1 - passed, "total": 1, "pass_rate": f64::from(passed)}}).to_string());
    }
    let output = tool(&["aggregate-benchmark", text(dir.path())]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let benchmark: Value = serde_json::from_str(
        &fs::read_to_string(dir.path().join("benchmark.json")).unwrap_or_default(),
    )
    .unwrap_or(Value::Null);
    assert_eq!(
        benchmark["run_summary"]["with_skill"]["pass_rate"]["mean"],
        json!(1.0),
        "{benchmark}"
    );
    assert_eq!(
        benchmark["run_summary"]["without_skill"]["pass_rate"]["mean"],
        json!(0.0),
        "{benchmark}"
    );
}

#[test]
fn rust_clean_refuses_age_cutoffs_below_one_day_and_missing_roots() {
    let refused = tool(&["rust-clean", "--age-days", "0", "--dry-run"]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("refusing age cutoffs below 1 day"));
    let missing = tool(&[
        "rust-clean",
        "--root",
        "/nonexistent-root-for-test",
        "--dry-run",
    ]);
    assert_eq!(missing.status.code(), Some(2));
}

struct Holder(std::process::Child);

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn age(path: &Path, days: u64) {
    let when = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 24 * 60 * 60);
    fs::File::open(path)
        .and_then(|file| file.set_modified(when))
        .unwrap_or_else(|error| panic!("age {path:?}: {error}"));
}

fn stale_dir(cache: &Path, name: &str) -> std::path::PathBuf {
    let dir = cache.join(name);
    write(&dir.join("data"), "payload");
    age(&dir.join("data"), 10);
    age(&dir, 10);
    dir
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..200 {
        if ready() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn rust_clean_removes_only_stale_unprotected_unused_cache_entries() {
    let dir = TempDir::new().unwrap_or_else(|error| panic!("{error}"));
    let home = dir.path().join("home");
    let cache = home.join(".cache");
    let root = dir.path().join("proj");
    fs::create_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    let reaper = home.join(".local/bin/target-reaper");
    write(&reaper, "#!/bin/sh\nexit 0\n");
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&reaper, fs::Permissions::from_mode(0o755))
            .unwrap_or_else(|error| panic!("{error}"));
    }

    let stale = stale_dir(&cache, "stale-old");
    let protected_name = stale_dir(&cache, "Models");
    let protected_prefix = stale_dir(&cache, "athletic-worktrees");
    let fresh = cache.join("fresh-new");
    write(&fresh.join("data"), "payload");
    let nested_fresh = stale_dir(&cache, "nested-fresh");
    write(&nested_fresh.join("recent"), "touched today");
    let cwd_held = stale_dir(&cache, "held-by-cwd");
    let fd_held = stale_dir(&cache, "held-by-fd");
    let outside = stale_dir(dir.path(), "outside-target");
    std::os::unix::fs::symlink(&outside, cache.join("linked"))
        .unwrap_or_else(|error| panic!("{error}"));

    let cwd_child = Holder(
        Command::new("sleep")
            .arg("60")
            .current_dir(&cwd_held)
            .spawn()
            .unwrap_or_else(|error| panic!("{error}")),
    );
    let fd_child = Holder(
        Command::new("sh")
            .args(["-c", "exec 3<\"$1\"; exec sleep 60", "sh"])
            .arg(fd_held.join("data"))
            .spawn()
            .unwrap_or_else(|error| panic!("{error}")),
    );
    wait_until("the cwd holder", || {
        fs::read_link(format!("/proc/{}/cwd", cwd_child.0.id()))
            .is_ok_and(|cwd| cwd.ends_with("held-by-cwd"))
    });
    wait_until("the fd holder", || {
        fs::read_link(format!("/proc/{}/fd/3", fd_child.0.id()))
            .is_ok_and(|file| file.ends_with("held-by-fd/data"))
    });

    let clean = |extra: &[&str]| {
        let mut args = vec![
            "rust-clean",
            "--skip-protected-report",
            "--root",
            text(&root),
            "--reaper",
            text(&reaper),
        ];
        args.extend_from_slice(extra);
        Command::new(env!("CARGO_BIN_EXE_skill-tools"))
            .args(args)
            .env("HOME", &home)
            .output()
            .unwrap_or_else(|error| panic!("spawn: {error}"))
    };

    let dry = clean(&["--dry-run"]);
    assert_eq!(
        dry.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(stale.exists(), "a dry run removes nothing");

    let live = clean(&[]);
    assert_eq!(
        live.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&live.stderr)
    );
    let report = stdout(&live);
    assert!(
        report.contains("[REMOVED]") && report.contains("stale-old"),
        "{report}"
    );
    assert!(
        !stale.exists(),
        "a stale, unprotected, unused entry is removed"
    );
    for survivor in [
        &protected_name,
        &protected_prefix,
        &fresh,
        &nested_fresh,
        &cwd_held,
        &fd_held,
        &outside,
    ] {
        assert!(survivor.exists(), "{survivor:?} must survive: {report}");
    }
    assert!(
        cache.join("linked").exists() && outside.join("data").exists(),
        "symlinked targets are never followed"
    );
    assert!(
        report.contains("in use by a process")
            && report.contains("held-by-cwd")
            && report.contains("held-by-fd"),
        "{report}"
    );

    drop(cwd_child);
    drop(fd_child);
    let released = clean(&[]);
    assert_eq!(
        released.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&released.stderr)
    );
    assert!(
        !cwd_held.exists() && !fd_held.exists(),
        "entries are removed once no process holds them"
    );
    for survivor in [
        &protected_name,
        &protected_prefix,
        &fresh,
        &nested_fresh,
        &outside,
    ] {
        assert!(survivor.exists(), "{survivor:?} must still survive");
    }
}
