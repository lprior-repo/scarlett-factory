//! End-to-end checks of `skill-tools planner` against the behavior of the retired `planner.nu`.
#![allow(clippy::panic)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

const WEAK_TASK: &str = r#"{"id":"t2","title":"Weak task","type":"task","priority":3,"effort":"1hr","description":"d",
"ears":{"ubiquitous":["THE SYSTEM SHALL work correctly"],"event_driven":[{"trigger":"WHEN a","shall":"THE SYSTEM SHALL b"}],
"unwanted":[{"condition":"IF a","shall_not":"THE SYSTEM SHALL NOT b","because":"c"}]},
"contracts":{"preconditions":["Config is valid"],"postconditions":["Operation success"],"invariants":["one"]},
"tests":{"happy":["login works with example.com","it succeeds with mock"],"error":["a","b"]}}"#;

const STRONG_TASK: &str = r#"{"id":"t1","title":"Add login","type":"feature","priority":1,"effort":"2hr","description":"Login flow",
"ears":{"ubiquitous":["THE SYSTEM SHALL log in users"],"event_driven":[{"trigger":"WHEN user submits","shall":"THE SYSTEM SHALL verify"}],
"unwanted":[{"condition":"IF bad","shall_not":"THE SYSTEM SHALL NOT leak","because":"security"},{"condition":"IF x","shall_not":"THE SYSTEM SHALL NOT y","because":"z"}]},
"contracts":{"preconditions":["File exists at /etc/x"],"postconditions":["Exit code is 0"],"invariants":["No secrets in logs","Timestamps ISO8601"]},
"tests":{"happy":["login with creds returns 200","login refresh returns token"],"error":["missing password returns 3","invalid input returns 4"],"edge":["empty username"],"contract":["pre holds"]},
"research":{"files":["src/auth.rs","src/b.rs"],"patterns":["fn login"],"questions":["Which hash?"]},
"inversions":{"security_failures":[{"failure":"leak","prevention":"redact","test_for_it":"t"}]},
"implementation":{"phase_0":["read"],"phase_1":["tests"],"phase_2":["impl"]},
"anti_hallucination":{"read_before_write":[{"file":"src/auth.rs","must_read_first":true,"key_sections_to_understand":["all"]}]},
"context":{"related_files":["src/a.rs"],"similar":["other"]}}"#;

struct Lab {
    home: TempDir,
    work: TempDir,
}

impl Lab {
    /// A sandboxed HOME with a recording `bd` stub.
    fn new() -> Self {
        let lab = Self {
            home: TempDir::new().unwrap_or_else(|e| panic!("tempdir: {e}")),
            work: TempDir::new().unwrap_or_else(|e| panic!("tempdir: {e}")),
        };
        lab.stub(
            "bd",
            "printf '%s\\n' \"$*\" >> \"$HOME/bd.log\"\nif [ \"$1\" = create ]; then echo 'Created vb-abc123'; fi\n",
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

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_skill-tools"));
        command
            .arg("planner")
            .args(args)
            .current_dir(self.work.path())
            .env("HOME", self.home.path())
            .env("TMPDIR", self.home.path())
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.home.path().join("bin").display()),
            )
            .env("BEADS_SCHEMA_DIR", self.home.path().join("schemas"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args)
            .output()
            .unwrap_or_else(|e| panic!("spawn: {e}"))
    }

    fn init(&self) {
        let out = self.run(&["init", "--session-id", "s1", "--description", "Demo plan"]);
        assert!(out.status.success(), "{}", stderr(&out));
    }

    fn add(&self, task: &str) -> Output {
        self.run(&["add-task", "s1", "--task-json", task])
    }

    fn bd_log(&self) -> String {
        fs::read_to_string(self.home.path().join("bd.log")).unwrap_or_default()
    }

    fn session(&self) -> String {
        read(
            &self
                .home
                .path()
                .join(".local/share/planner/sessions/s1.yml"),
        )
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path:?}: {e}"))
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn bead_id(lab: &Lab) -> String {
    let shown = stdout(&lab.run(&["show-tasks", "s1"]));
    shown
        .lines()
        .find_map(|line| line.trim().strip_prefix("Bead: ").map(str::to_owned))
        .unwrap_or_else(|| panic!("no bead in:\n{shown}"))
}

#[test]
fn weak_task_fails_all_three_reviews_and_the_gate() {
    let lab = Lab::new();
    lab.init();
    assert!(lab.add(WEAK_TASK).status.success());

    let review = stdout(&lab.run(&["review-task", "s1", "t2"]));
    assert!(review.contains("│ Score: 55/100 (Grade: F)"), "{review}");
    assert!(review.contains("│ Score: 35/100 (Grade: F)"), "{review}");
    assert!(review.contains("│ Score: -15/100 (Grade: F)"), "{review}");
    assert!(review.contains("OVERALL QUALITY SCORE: 25/100"), "{review}");
    assert!(
        review.contains("Vague precondition: 'Config is valid'"),
        "{review}"
    );
    assert!(
        review.contains("Tests use mocks/stubs - reduces confidence"),
        "{review}"
    );

    let gate = lab.run(&["quality-gate", "s1"]);
    assert_eq!(gate.status.code(), Some(1));
    let text = stdout(&gate);
    assert!(text.contains("❌ t2: Weak task - FAIL 25/100"), "{text}");
    assert!(
        text.contains("Results: 0 passed, 0 warnings, 1 failures"),
        "{text}"
    );
    assert!(stderr(&gate).contains("1 tasks failed quality review"));
}

#[test]
fn strong_task_passes_the_gate() {
    let lab = Lab::new();
    lab.init();
    assert!(lab.add(STRONG_TASK).status.success());
    let gate = lab.run(&["quality-gate", "s1"]);
    let text = stdout(&gate);
    assert!(gate.status.success(), "{text}");
    assert!(text.contains("✅ t1: Add login - PASS 100/100"), "{text}");
}

#[test]
fn add_task_rejects_bad_input_without_touching_the_session() {
    let lab = Lab::new();
    lab.init();
    let before = lab.session();
    for (task, message) in [
        (
            r#"{"id":"a1","title":"x","type":"nope"}"#,
            "Invalid type 'nope'. Must be one of: feature, bug, task, epic, chore",
        ),
        (
            r#"{"id":"a1","title":"x","priority":9}"#,
            "Invalid priority 9. Must be 0-4.",
        ),
        (
            r#"{"id":"a1","title":"x","effort":"9hr"}"#,
            "Invalid effort '9hr'. Must be one of: 15min, 30min, 1hr, 2hr, 4hr",
        ),
        (r#"{"title":"x"}"#, "Task must have 'id' field"),
        ("{not json", "Invalid JSON:"),
    ] {
        let out = lab.add(task);
        assert_eq!(out.status.code(), Some(1), "{task}");
        assert!(stderr(&out).contains(message), "{task}: {}", stderr(&out));
    }
    assert_eq!(lab.session(), before);
}

#[test]
fn schema_violations_are_listed_and_the_task_is_not_stored() {
    let lab = Lab::new();
    lab.init();
    let broken = STRONG_TASK
        .replace(
            r#""trigger":"WHEN user submits""#,
            r#""trigger":"user submits""#,
        )
        .replace(
            r#""happy":["login with creds returns 200","login refresh returns token"]"#,
            r#""happy":["only one"]"#,
        );
    let out = lab.add(&broken);
    assert_eq!(out.status.code(), Some(1));
    let printed = stdout(&out);
    assert!(
        printed.contains("❌ Task validation failed:\n"),
        "{printed}"
    );
    assert!(
        printed.contains(
            "   ears.event_driven.0.trigger: invalid value \"user submits\" (out of bound =~\"^WHEN .+\")"
        ),
        "{printed}"
    );
    assert!(
        printed.contains("   tests.happy: invalid value [\"only one\"]"),
        "{printed}"
    );
    assert!(stderr(&out).contains("Task does not conform to the task schema"));
    assert!(!lab.session().contains("t1"));
}

#[test]
fn unknown_top_level_fields_are_refused() {
    let lab = Lab::new();
    lab.init();
    let out = lab.add(&STRONG_TASK.replace(r#""title":"#, r#""surprise":1,"title":"#));
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stdout(&out).contains("   surprise: field not allowed"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn duplicate_task_ids_and_traversing_session_ids_are_refused() {
    let lab = Lab::new();
    lab.init();
    assert!(lab.add(STRONG_TASK).status.success());
    let dup = lab.add(STRONG_TASK);
    assert!(stderr(&dup).contains("Task ID 't1' already exists in session"));
    for id in ["a/b", "..", "a\\\\b"] {
        let out = lab.run(&["status", id]);
        assert_eq!(out.status.code(), Some(1), "{id}");
        assert!(
            stderr(&out).contains("Session ID must not contain path separators or '..'"),
            "{id}"
        );
    }
    let again = lab.run(&["init", "--session-id", "s1", "--description", "x"]);
    assert!(stderr(&again).contains("Session 's1' already exists."));
}

#[test]
fn task_json_is_read_from_stdin_when_dash() {
    let lab = Lab::new();
    lab.init();
    let mut child = lab
        .command(&["add-task", "s1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn: {e}"));
    std::io::Write::write_all(
        &mut child.stdin.take().unwrap_or_else(|| panic!("stdin")),
        WEAK_TASK.as_bytes(),
    )
    .unwrap_or_else(|e| panic!("write: {e}"));
    let out = child
        .wait_with_output()
        .unwrap_or_else(|e| panic!("wait: {e}"));
    assert!(
        stdout(&out).contains("✅ Task added: t2 - Weak task"),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
}

#[test]
fn lifecycle_generates_validates_creates_and_refreshes_the_bead() {
    let lab = Lab::new();
    lab.init();
    assert!(lab.add(STRONG_TASK).status.success());

    let generated = lab.run(&["generate-bead", "s1", "t1"]);
    assert!(generated.status.success(), "{}", stderr(&generated));
    let bead = bead_id(&lab);
    let schema = lab.home.path().join("schemas").join(format!("{bead}.cue"));
    let cue = read(&schema);
    assert!(
        cue.contains("happy_path_tests: [...string] & list.MinItems(2)"),
        "{cue}"
    );
    assert!(cue.contains("\"login with creds returns 200\","), "{cue}");

    let markdown = stdout(&lab.run(&["show-bead", "s1", &bead]));
    assert!(
        markdown.starts_with(&format!("# BEAD: {bead} — Add login\n")),
        "{markdown}"
    );
    assert!(markdown.contains("Priority: `P1`"));
    assert!(markdown.contains("- Trigger: WHEN user submits\n  - Shall: THE SYSTEM SHALL verify"));
    assert!(markdown.contains("1. login with creds returns 200\n2. login refresh returns token"));
    assert!(markdown.contains("- src/auth.rs — must_read_first=true"));
    assert!(markdown.contains(
        "Phase 3 — Integration:\n- None specified. Research must fill this before implementation."
    ));

    let early = lab.run(&["create", "s1", &bead]);
    assert!(
        stderr(&early).contains("Cannot create bead")
            && stderr(&early).contains("status is GENERATED, must be VALID")
    );

    let valid = lab.run(&["validate", "s1", &bead]);
    assert!(
        stdout(&valid).contains(&format!("✅ Bead validated: {bead}")),
        "{}{}",
        stdout(&valid),
        stderr(&valid)
    );

    let created = lab.run(&["create", "s1", &bead]);
    assert!(
        stdout(&created).contains(&format!(
            "✅ Bead created in bd: {bead} -> Created vb-abc123"
        )),
        "{}",
        stderr(&created)
    );
    let log = lab.bd_log();
    assert!(
        log.contains("create --title Add login -t feature -p 1 -d # CUE Validation Schema"),
        "{log}"
    );
    assert!(
        log.contains(&format!(
            "# Validate implementation: cue vet {} implementation.cue",
            schema.display()
        )),
        "{log}"
    );

    let report = stdout(&lab.run(&["report", "s1"]));
    assert!(
        report.contains("  ✅ Successfully created: 1 beads"),
        "{report}"
    );
    assert!(
        report.contains("  • Created vb-abc123: Add login"),
        "{report}"
    );

    let refreshed = lab.run(&["refresh-created", "s1"]);
    assert!(
        stdout(&refreshed)
            .contains("✅ Refreshed 1 created bd issues from planner session s1. Skipped: 0"),
        "{}{}",
        stdout(&refreshed),
        stderr(&refreshed)
    );
    assert!(
        lab.bd_log().contains("update vb-abc123 --body-file "),
        "{}",
        lab.bd_log()
    );
    assert!(lab.session().contains("refreshed_at:"));
}

#[test]
fn failed_bd_create_is_recorded_and_wrapped() {
    let lab = Lab::new();
    lab.init();
    assert!(lab.add(STRONG_TASK).status.success());
    assert!(lab.run(&["generate-bead", "s1", "t1"]).status.success());
    let bead = bead_id(&lab);
    assert!(lab.run(&["validate", "s1", &bead]).status.success());
    lab.stub("bd", "echo 'dolt is down' >&2\nexit 7\n");
    let out = lab.run(&["create", "s1", &bead]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).contains("❌ Bead creation failed"));
    assert!(
        stderr(&out).contains("Failed to create bead: Creation failed"),
        "{}",
        stderr(&out)
    );
    let session = lab.session();
    assert!(
        session.contains("creation_error:") && session.contains("dolt is down"),
        "{session}"
    );
    assert!(session.contains("failed: 1"), "{session}");
}

#[test]
fn process_runs_every_phase_and_reports() {
    let lab = Lab::new();
    lab.init();
    assert!(lab.add(STRONG_TASK).status.success());
    let out = lab.run(&["process", "s1"]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    for phase in [
        "Phase 1: Generating beads...",
        "Phase 2: Validating beads...",
        "Phase 3: Creating beads in bd...",
        "PLANNING SESSION REPORT",
    ] {
        assert!(text.contains(phase), "{phase}\n{text}");
    }
    assert!(text.contains("• Created vb-abc123: Add login"), "{text}");
    let listing = stdout(&lab.run(&["list"]));
    assert!(
        listing.contains("• s1\n  Status: INITIALIZED | Tasks: 1 | Created: 1\n  Demo plan"),
        "{listing}"
    );
    assert!(stdout(&lab.run(&["reset", "s1"])).contains("✅ Session reset: s1"));
    assert!(stdout(&lab.run(&["reset", "s1"])).contains("⚠️  Session not found: s1"));
}

#[test]
fn validate_requires_bd_on_path() {
    let lab = Lab::new();
    lab.init();
    let out = lab
        .command(&["validate", "s1", "b"])
        .env("PATH", "/nonexistent")
        .output()
        .unwrap_or_else(|e| panic!("spawn: {e}"));
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("Required command 'bd' not found. Ensure beads is installed."));
}
