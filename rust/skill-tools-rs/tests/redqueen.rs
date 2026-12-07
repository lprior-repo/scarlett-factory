//! End-to-end checks of `skill-tools redqueen`, the native replacement for `liza-advanced.nu`.
#![allow(clippy::panic)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

use tempfile::TempDir;

struct Lab {
    home: TempDir,
}

impl Lab {
    /// A sandboxed HOME (blackboard lives under it) with a recording `bd` stub on PATH.
    fn new() -> Self {
        let lab = Self {
            home: TempDir::new().unwrap_or_else(|e| panic!("tempdir: {e}")),
        };
        lab.stub(
            "bd",
            "printf '%s\\n' \"$*\" >> \"$HOME/bd.log\"\necho 'Created vb-abc123'\n",
        );
        lab
    }

    fn stub(&self, name: &str, body: &str) {
        let dir = self.home.path().join("bin");
        fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("mkdir: {e}"));
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap_or_else(|e| panic!("write: {e}"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
            .unwrap_or_else(|e| panic!("chmod: {e}"));
    }

    fn rq(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_skill-tools"))
            .arg("redqueen")
            .args(args)
            .current_dir(self.home.path())
            .env("HOME", self.home.path())
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.home.path().join("bin").display()),
            )
            .output()
            .unwrap_or_else(|e| panic!("spawn: {e}"))
    }

    /// Run, require success, return stdout.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.rq(args);
        assert!(
            out.status.success(),
            "{args:?} failed: {}{}",
            stdout(&out),
            stderr(&out)
        );
        stdout(&out)
    }

    /// Run, require failure with `code`, return stderr.
    fn refused(&self, args: &[&str], code: i32) -> String {
        let out = self.rq(args);
        assert_eq!(
            out.status.code(),
            Some(code),
            "{args:?}: {}{}",
            stdout(&out),
            stderr(&out)
        );
        stderr(&out)
    }

    /// A claimed task in the middle of generation 1.
    fn active_task(&self, id: &str) {
        self.ok(&["task-add", id, "--champion", "main"]);
        self.ok(&["claim", id, "agent-a"]);
        self.ok(&["gen-start", id]);
    }

    fn bd_log(&self) -> String {
        fs::read_to_string(self.home.path().join("bd.log")).unwrap_or_default()
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn task_ids_are_unique_and_states_gate_every_transition() {
    let lab = Lab::new();
    lab.ok(&["init"]);
    assert!(lab.ok(&["init"]).contains("already exists"));
    lab.ok(&["task-add", "t1"]);
    assert!(
        lab.refused(&["task-add", "t1"], 1)
            .contains("task 't1' already exists")
    );
    assert!(
        lab.refused(&["task-add", "  "], 1)
            .contains("task_id cannot be empty")
    );
    assert!(
        lab.refused(&["gen-start", "t1"], 1)
            .contains("status is 'UNCLAIMED'")
    );
    lab.ok(&["claim", "t1", "agent-a"]);
    assert!(
        lab.refused(&["claim", "t1", "agent-b"], 1)
            .contains("expected UNCLAIMED")
    );
    lab.ok(&["gen-start", "t1"]);
    assert!(
        lab.refused(&["gen-start", "t1"], 1)
            .contains("generation 1 is still active")
    );
    assert!(
        lab.refused(&["coder-submit", "t1", "agent-a"], 1)
            .contains("generation is still active")
    );
    assert!(
        lab.refused(&["gen-survivor", "nope", "d", "x"], 1)
            .contains("Task 'nope' not found")
    );
}

#[test]
fn survivor_locks_a_regression_updates_the_landscape_and_files_a_bead() {
    let lab = Lab::new();
    lab.active_task("t1");
    let report = lab.ok(&[
        "gen-survivor",
        "t1",
        "parse",
        "exit 1",
        "--severity",
        "CRITICAL",
        "--title",
        "parser panics",
        "--actual_exit",
        "1",
    ]);
    assert!(
        report.contains("[GEN-1-1] CRITICAL: parser panics"),
        "{report}"
    );
    assert!(report.contains("BEAD FILED: Created vb-abc123"), "{report}");
    assert_eq!(
        lab.bd_log().trim(),
        "create --title [Red Queen] CRITICAL: parser panics --type bug --priority=0"
    );

    lab.ok(&["gen-discard", "t1", "parse"]);
    let landscape = lab.ok(&["landscape", "t1"]);
    assert!(landscape.contains("Survivors:   1"), "{landscape}");
    assert!(
        landscape.contains("parse                    2       1           0.5       CONTESTED"),
        "{landscape}"
    );
    let lineage = lab.ok(&["lineage", "t1"]);
    assert!(
        lineage.contains("[GEN-1-1] CRITICAL gen=1 dim=parse"),
        "{lineage}"
    );
    assert!(lineage.contains("cmd: exit 1"), "{lineage}");
    let exported: serde_json::Value =
        serde_json::from_str(&lab.ok(&["export-json", "t1"])).unwrap_or_default();
    assert_eq!(exported["beads_filed"][0]["finding_id"], "GEN-1-1");
    assert_eq!(exported["findings"][0]["title"], "parser panics");
}

#[test]
fn survivor_without_title_is_named_after_dimension_and_command() {
    let lab = Lab::new();
    lab.active_task("t1");
    lab.ok(&["gen-survivor", "t1", "io", "echo boom"]);
    let findings = lab.ok(&["findings", "t1"]);
    assert!(
        findings.contains("[GEN-1-1] MAJOR: io: echo boom"),
        "{findings}"
    );
}

#[test]
fn survivors_need_an_active_generation_and_a_dimension() {
    let lab = Lab::new();
    lab.ok(&["task-add", "t1"]);
    lab.ok(&["claim", "t1", "a"]);
    assert!(
        lab.refused(&["gen-survivor", "t1", "d", "x"], 1)
            .contains("no active generation")
    );
    lab.ok(&["gen-start", "t1"]);
    assert!(
        lab.refused(&["gen-survivor", "t1", "", "x"], 1)
            .contains("dimension cannot be empty")
    );
    assert!(
        lab.refused(&["gen-end", "t1", "--survivors_this_gen", "-1"], 1)
            .contains("cannot be negative")
    );
}

#[test]
fn equilibrium_needs_three_quiet_generations_and_exhausted_dimensions() {
    let lab = Lab::new();
    lab.active_task("t1");
    lab.ok(&["gen-survivor", "t1", "parse", "exit 1"]);
    lab.ok(&["gen-end", "t1", "--survivors_this_gen", "1"]);
    lab.refused(&["equilibrium", "t1"], 1);
    for generation in 2..=4 {
        lab.ok(&["gen-start", "t1"]);
        lab.ok(&["gen-discard", "t1", "parse"]);
        let ended = lab.ok(&["gen-end", "t1"]);
        if generation == 4 {
            assert!(ended.contains("EQUILIBRIUM: 3 consecutive"), "{ended}");
        }
    }
    let verdict = lab.ok(&["equilibrium", "t1"]);
    assert!(verdict.contains("EQUILIBRIUM: YES"), "{verdict}");
}

#[test]
fn every_fifth_generation_reawakens_dormant_dimensions() {
    let lab = Lab::new();
    lab.active_task("t1");
    lab.ok(&["gen-survivor", "t1", "parse", "exit 1"]);
    lab.ok(&["gen-end", "t1", "--survivors_this_gen", "1"]);
    for _ in 2..=4 {
        lab.ok(&["gen-start", "t1"]);
        lab.ok(&["gen-end", "t1"]);
    }
    lab.ok(&["gen-start", "t1"]);
    let ended = lab.ok(&["gen-end", "t1"]);
    assert!(ended.contains("REAWAKENED: parse"), "{ended}");
    assert!(ended.contains("equilibrium suppressed"), "{ended}");
    let advice = lab.ok(&["allocate", "t1"]);
    assert!(
        advice.contains("Escalation multiplier: 2.0x [gen 5]"),
        "{advice}"
    );
    assert!(
        advice.contains("parse") && advice.contains("HEMORRHAGING"),
        "{advice}"
    );
}

#[test]
fn the_ratchet_blocks_approval_until_every_check_passes() {
    let lab = Lab::new();
    lab.active_task("t1");
    lab.ok(&["task-add-check", "t1", "exit 0"]);
    lab.ok(&["task-add-check", "t1", "exit 3", "--expect_exit", "3"]);
    lab.ok(&["gen-end", "t1"]);
    assert!(
        lab.refused(&["coder-submit", "t1", "someone-else"], 1)
            .contains("does not match claimed agent 'agent-a'")
    );
    lab.ok(&["coder-submit", "t1", "agent-a"]);
    lab.ok(&["task-add-check", "t1", "exit 9"]);
    let broken = lab.refused(&["validate", "t1"], 1);
    assert!(
        broken.is_empty(),
        "failures are reported on stdout: {broken}"
    );
    assert!(
        lab.refused(&["approve", "t1"], 1)
            .contains("validation has failures")
    );
    let verdict = lab.ok(&["verdict", "t1"]);
    assert!(verdict.contains("All checks pass: false"), "{verdict}");
    assert!(verdict.contains("Final:       CROWN FORFEIT"), "{verdict}");

    let rejected = lab.ok(&["reject", "t1", "--reason", "ratchet broken"]);
    assert!(
        rejected.contains("validation_results cleared"),
        "{rejected}"
    );
    let shown = lab.ok(&["show", "--task", "t1"]);
    assert!(shown.contains("REJECTED: ratchet broken"), "{shown}");
}

#[test]
fn a_passing_ratchet_walks_approve_and_merge() {
    let lab = Lab::new();
    lab.active_task("t1");
    lab.ok(&["task-add-check", "t1", "exit 0"]);
    lab.ok(&["gen-end", "t1"]);
    lab.ok(&["coder-submit", "t1", "agent-a"]);
    assert!(
        lab.refused(&["merge", "t1"], 1)
            .contains("status is 'READY_FOR_REVIEW', expected 'APPROVED'")
    );
    let validated = lab.ok(&["validate", "t1"]);
    assert!(validated.contains("ALL CHECKS PASS"), "{validated}");
    lab.ok(&["approve", "t1"]);
    assert!(
        lab.refused(&["task-add-check", "t1", "exit 0"], 1)
            .contains("cannot modify post-approval")
    );
    lab.ok(&["merge", "t1"]);
    let shown = lab.ok(&["show"]);
    assert!(
        shown
            .contains("t1: status=MERGED gen=1 survivors=0 lineage=1 beads=0 crown=CROWN DEFENDED"),
        "{shown}"
    );
}

#[test]
fn validate_needs_at_least_one_check() {
    let lab = Lab::new();
    lab.active_task("t1");
    assert!(
        lab.refused(&["validate", "t1"], 1)
            .contains("no done_when checks exist")
    );
}

#[test]
fn regression_must_fail_on_current_code_unless_forced() {
    let lab = Lab::new();
    lab.active_task("t1");
    assert!(
        lab.refused(&["regress", "t1", "exit 0"], 1)
            .contains("already passes on current code")
    );
    let locked = lab.ok(&["regress", "t1", "exit 1"]);
    assert!(
        locked.contains("Champion exits 1 — confirmed failing"),
        "{locked}"
    );
    lab.ok(&["regress", "t1", "exit 0", "--force"]);
    let lineage = lab.ok(&["lineage", "t1"]);
    assert_eq!(lineage.matches("[REGRESSION]").count(), 2, "{lineage}");
}

#[test]
fn lineage_replay_scores_each_generation() {
    let lab = Lab::new();
    lab.active_task("t1");
    lab.ok(&["gen-survivor", "t1", "a", "exit 0"]);
    lab.ok(&["gen-end", "t1", "--survivors_this_gen", "1"]);
    lab.ok(&["gen-start", "t1"]);
    lab.ok(&["gen-survivor", "t1", "b", "exit 5"]);
    let replay = lab.ok(&["lineage-replay", "t1"]);
    assert!(replay.contains("DEFEATED [gen 1] a: exit 0"), "{replay}");
    assert!(
        replay.contains("SURVIVED [gen 2] b: exit 5 [expected=0 got=5]"),
        "{replay}"
    );
    assert!(
        replay.contains("Gen 1: 1/1 defeated — ALL DEFEATED"),
        "{replay}"
    );
    assert!(
        replay.contains("Gen 2: 0/1 defeated — 1 SURVIVORS REMAIN"),
        "{replay}"
    );
    assert!(
        replay.contains("LINEAGE BROKEN: 1 predecessors"),
        "{replay}"
    );
}

#[test]
fn spec_mine_locks_readme_help_and_debt_checks() {
    let lab = Lab::new();
    lab.stub(
        "fakecli",
        "if [ \"$1\" = --help ]; then printf 'Usage: cli\\n\\nCommands:\\n  build  b\\n  help   h\\n  run    r\\n\\nOptions:\\n'; fi\n",
    );
    let project = lab.home.path().join("proj");
    fs::create_dir_all(project.join("src")).unwrap_or_else(|e| panic!("mkdir: {e}"));
    fs::write(
        project.join("README.md"),
        "# demo\n```bash\n# note\n$ echo one\nls\n```\n```json\n{}\n```\n",
    )
    .unwrap_or_else(|e| panic!("write: {e}"));
    fs::write(project.join("src/lib.rs"), "// TODO: later\n")
        .unwrap_or_else(|e| panic!("write: {e}"));
    lab.ok(&["task-add", "t1"]);
    let mined = lab.ok(&[
        "spec-mine",
        "t1",
        project.to_str().unwrap_or_default(),
        "--bin",
        "fakecli",
    ]);
    assert!(
        mined.contains("CHECK LOCKED [spec-help]: fakecli build --help"),
        "{mined}"
    );
    assert!(!mined.contains("fakecli help --help"), "{mined}");
    assert!(mined.contains("SPEC MINING COMPLETE: 6 checks"), "{mined}");
    let lineage = lab.ok(&["lineage", "t1"]);
    assert!(lineage.contains("dim=spec-readme"), "{lineage}");
    assert!(lineage.contains("&& echo one"), "{lineage}");
    assert!(lineage.contains("&& ls"), "{lineage}");
    assert!(lineage.contains("dim=spec-debt"), "{lineage}");
    assert!(
        lineage.contains("OBSERVATION gen=0 dim=spec-debt"),
        "{lineage}"
    );
}

#[test]
fn mutants_that_survive_become_survivors_and_public_api_is_critical() {
    let lab = Lab::new();
    let project = lab.home.path().join("proj");
    fs::create_dir_all(&project).unwrap_or_else(|e| panic!("mkdir: {e}"));
    fs::write(project.join("Cargo.toml"), "[package]\nname=\"x\"\n")
        .unwrap_or_else(|e| panic!("write: {e}"));
    // cargo-mutants stand-in that writes the real nested outcome shape
    lab.stub(
        "cargo",
        r#"mkdir -p mutants.out
cat > mutants.out/outcomes.json <<'J'
{"outcomes":[
 {"scenario":"Baseline","summary":"Success"},
 {"scenario":{"Mutant":{"name":"replace add -> i32 with 0","file":"src/lib.rs","function":{"function_name":"add"}}},"summary":"MissedMutant"},
 {"scenario":{"Mutant":{"name":"replace helper -> bool with true","file":"src/util.rs","function":{"function_name":"helper"}}},"summary":"MissedMutant"},
 {"scenario":{"Mutant":{"name":"replace sub","file":"src/util.rs","function":{"function_name":"sub"}}},"summary":"CaughtMutant"},
 {"scenario":{"Mutant":{"name":"x","file":"src/util.rs","function":{"function_name":"x"}}},"summary":"Unviable"}
]}
J
"#,
    );
    lab.active_task("t1");
    let out = lab.ok(&["mutate", "t1", project.to_str().unwrap_or_default()]);
    assert!(
        out.contains("MUTATION RESULTS: 1 caught, 2 missed, 0 timeout, 1 unviable"),
        "{out}"
    );
    assert!(
        out.contains("CRITICAL MISSED: replace add -> i32 with 0"),
        "{out}"
    );
    assert!(
        out.contains("MAJOR MISSED: replace helper -> bool with true"),
        "{out}"
    );
    let log = lab.bd_log();
    assert!(
        log.contains("[Red Queen] CRITICAL: Uncaught mutant: replace add -> i32 with 0"),
        "{log}"
    );
    let landscape = lab.ok(&["landscape", "t1"]);
    assert!(
        landscape.contains("mutation                 3       2"),
        "{landscape}"
    );
}

#[test]
fn mutation_testing_requires_rust_and_an_active_generation() {
    let lab = Lab::new();
    lab.active_task("t1");
    assert!(
        lab.refused(
            &["mutate", "t1", lab.home.path().to_str().unwrap_or_default()],
            1
        )
        .contains("no Cargo.toml")
    );
    lab.ok(&["task-add", "t2"]);
    assert!(
        lab.refused(&["mutate", "t2", "/tmp"], 1)
            .contains("status is 'UNCLAIMED'")
    );
}

#[test]
fn check_ratio_is_the_locked_form_of_the_ratio_gates() {
    let lab = Lab::new();
    lab.stub(
        "tokei",
        r#"printf '{"Rust":{"code":100,"comments":2,"reports":[{"name":"src/a.rs","stats":{"code":80}},{"name":"tests/t.rs","stats":{"code":20}}]},"Total":{"code":100}}'"#,
    );
    let dir = lab.home.path().to_str().unwrap_or_default().to_owned();
    lab.refused(&["check-ratio", &dir, "--kind", "test", "--min", "0.5"], 1);
    lab.ok(&["check-ratio", &dir, "--kind", "test", "--min", "0.2"]);
    lab.refused(
        &["check-ratio", &dir, "--kind", "comment", "--min", "0.05"],
        1,
    );
    lab.ok(&["check-ratio", &dir, "--kind", "comment", "--min", "0.02"]);
}

#[test]
fn quality_gate_records_a_low_test_ratio_as_a_locked_survivor() {
    let lab = Lab::new();
    lab.stub(
        "tokei",
        r#"printf '{"Rust":{"code":100,"comments":2,"reports":[{"name":"src/a.rs","stats":{"code":100}}]}}'"#,
    );
    lab.active_task("t1");
    let dir = lab.home.path().to_str().unwrap_or_default().to_owned();
    let gate = lab.ok(&["quality-gate", "t1", &dir]);
    assert!(
        gate.contains("FAIL: Test-to-code ratio 0.0 < 0.5"),
        "{gate}"
    );
    let lineage = lab.ok(&["lineage", "t1"]);
    assert!(lineage.contains("dim=quality-test-coverage"), "{lineage}");
    assert!(lineage.contains("redqueen check-ratio"), "{lineage}");
    assert!(
        !lineage.contains("nu "),
        "locked checks must not need Nushell: {lineage}"
    );
}

#[test]
fn test_weakening_is_blocked_for_test_and_tests_directories() {
    let lab = Lab::new();
    let repo = lab.home.path().join("repo");
    fs::create_dir_all(repo.join("tests")).unwrap_or_else(|e| panic!("mkdir: {e}"));
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap_or_else(|e| panic!("git: {e}"));
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
    };
    git(&["init", "-q"]);
    fs::write(repo.join("tests/a.rs"), "// one\n").unwrap_or_else(|e| panic!("write: {e}"));
    git(&["add", "."]);
    git(&["commit", "-qm", "init"]);
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_skill-tools"))
            .arg("redqueen")
            .arg("assert-no-test-weakening")
            .args(extra)
            .current_dir(&repo)
            .env("HOME", lab.home.path())
            .output()
            .unwrap_or_else(|e| panic!("spawn: {e}"))
    };
    assert!(stdout(&run(&[])).contains("No test weakening detected"));
    fs::write(repo.join("tests/a.rs"), "// two\n").unwrap_or_else(|e| panic!("write: {e}"));
    let blocked = run(&[]);
    assert_eq!(blocked.status.code(), Some(1));
    assert!(
        stderr(&blocked).contains("tests/a.rs"),
        "{}",
        stderr(&blocked)
    );
    assert!(run(&["--allow-tests"]).status.success());
}

#[test]
fn a_corrupt_blackboard_is_reported_not_overwritten() {
    let lab = Lab::new();
    lab.ok(&["task-add", "t1"]);
    let board = lab.home.path().join(".local/share/liza/blackboard.yml");
    fs::write(&board, "- just\n- a list\n").unwrap_or_else(|e| panic!("write: {e}"));
    assert!(
        lab.refused(&["show"], 1)
            .contains("Blackboard corrupted — expected YAML record, got list")
    );
    assert_eq!(
        fs::read_to_string(&board).unwrap_or_default(),
        "- just\n- a list\n"
    );
    lab.ok(&["reset"]);
    assert!(lab.ok(&["show"]).is_empty());
}
