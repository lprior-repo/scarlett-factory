//! Quality gates (FP / DRY / coverage / test ratio) and the Fowler code + test review.
//!
//! Every failed gate is a survivor: its command is locked into the task's `done_when` ratchet.

use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use regex::Regex;
use serde_json::Value;
use walkdir::WalkDir;

use crate::redqueen::RULE;
use crate::redqueen_board::{
    Survivor, read_task, record_discard, record_survivor, require_active_generation, update_task,
};
use crate::redqueen_logic::{expand_dir, flt, int_of, round3, sh_quote, shell, truncate, which};
use crate::redqueen_mine::{Lang, detect_lang};

/// Fowler review limits.
pub struct Thresholds {
    pub complexity: i64,
    pub fn_length: i64,
    pub file_length: i64,
    pub nesting: i64,
    pub coverage: f64,
}

// ── gate recording ────────────────────────────────────────────────────────────

struct Gate<'a> {
    task_id: &'a str,
    severity: &'a str,
}

struct Failure<'a> {
    dimension: &'a str,
    /// `None` uses the review's severity.
    severity: Option<&'a str>,
    title: &'a str,
    cmd: &'a str,
    actual_exit: i64,
    stdout: &'a str,
    stderr: &'a str,
}

impl Gate<'_> {
    fn fail(&self, failure: &Failure<'_>) -> Result<()> {
        update_task(self.task_id, |task| {
            record_survivor(
                task,
                &Survivor {
                    dimension: failure.dimension,
                    severity: failure.severity.unwrap_or(self.severity),
                    title: failure.title,
                    cmd: failure.cmd,
                    expect_exit: 0,
                    actual_exit: failure.actual_exit,
                    stdout: failure.stdout,
                    stderr: failure.stderr,
                },
            )
            .map(|_| ())
        })
    }

    fn pass(&self, dimension: &str) -> Result<()> {
        update_task(self.task_id, |task| {
            record_discard(task, dimension);
            Ok(())
        })
    }

    /// Fail with a bare finding (no captured output, exit 1).
    fn fail_plain(
        &self,
        dimension: &str,
        severity: Option<&str>,
        title: &str,
        cmd: &str,
    ) -> Result<()> {
        self.fail(&Failure {
            dimension,
            severity,
            title,
            cmd,
            actual_exit: 1,
            stdout: "",
            stderr: "",
        })
    }
}

/// A command whose non-zero exit is a survivor.
struct ShellGate<'a> {
    pass_label: &'a str,
    fail_label: &'a str,
    dimension: &'a str,
    severity: Option<&'a str>,
    title: &'a str,
    /// Command run inside the project directory.
    command: &'a str,
}

fn run_shell_gate(gate: &Gate<'_>, quoted_dir: &str, spec: &ShellGate<'_>) -> Result<()> {
    let cmd = format!("cd {quoted_dir} && {}", spec.command);
    let result = shell(&cmd);
    if result.exit == 0 {
        println!("  PASS: {}", spec.pass_label);
        return gate.pass(spec.dimension);
    }
    println!("  FAIL: {}", spec.fail_label);
    gate.fail(&Failure {
        dimension: spec.dimension,
        severity: spec.severity,
        title: spec.title,
        cmd: &cmd,
        actual_exit: result.exit,
        stdout: &truncate(&result.stdout, 300),
        stderr: &truncate(&result.stderr, 300),
    })
}

// ── tokei ─────────────────────────────────────────────────────────────────────

pub struct Loc {
    pub src_lines: i64,
    pub test_lines: i64,
    pub comment_lines: i64,
    pub files: Vec<(String, i64)>,
}

impl Loc {
    #[allow(clippy::cast_precision_loss)]
    pub fn test_ratio(&self) -> f64 {
        if self.src_lines > 0 {
            round3(self.test_lines as f64 / self.src_lines as f64)
        } else {
            0.0
        }
    }

    #[allow(clippy::cast_precision_loss)]
    pub fn comment_ratio(&self) -> f64 {
        if self.src_lines > 0 {
            round3(self.comment_lines as f64 / self.src_lines as f64)
        } else {
            0.0
        }
    }
}

/// `tokei --output json` → code/comment totals and per-file code lines.
pub fn parse_tokei(raw: &str) -> Option<Loc> {
    let data: Value = serde_json::from_str(raw).ok()?;
    let mut loc = Loc {
        src_lines: 0,
        test_lines: 0,
        comment_lines: 0,
        files: Vec::new(),
    };
    for (language, entry) in data.as_object()? {
        if language == "Total" {
            continue;
        }
        loc.src_lines += int_of(entry, "code");
        loc.comment_lines += int_of(entry, "comments");
        for report in entry
            .get("reports")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let name = report
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let lines = report.get("stats").map_or(0, |stats| int_of(stats, "code"));
            if name.contains("test") || name.contains("spec") {
                loc.test_lines += lines;
            }
            loc.files.push((name.to_owned(), lines));
        }
    }
    Some(loc)
}

fn tokei(quoted_dir: &str) -> Option<Loc> {
    let run = shell(&format!(
        "cd {quoted_dir} && tokei --output json 2>/dev/null"
    ));
    if run.exit != 0 {
        return None;
    }
    parse_tokei(&run.stdout)
}

/// `check-ratio`: exit 0 when the ratio meets the minimum (the locked form of the ratio gates).
pub fn check_ratio(project_dir: &str, kind: &str, min: f64) -> u8 {
    let dir = expand_dir(project_dir);
    let Some(loc) = tokei(&sh_quote(&dir)) else {
        eprintln!("tokei is not available or failed in {dir}");
        return 2;
    };
    let ratio = match kind {
        "comment" => loc.comment_ratio(),
        _ => loc.test_ratio(),
    };
    println!("{kind} ratio {} (minimum {})", flt(ratio), flt(min));
    u8::from(ratio < min)
}

// ── quality-gate ──────────────────────────────────────────────────────────────

const RUST_FP_GATES: [ShellGate<'static>; 5] = [
    ShellGate {
        pass_label: "No Panic",
        fail_label: "No Panic (unwrap/expect/panic detected)",
        dimension: "fp-gate-no-panic",
        severity: None,
        title: "FP Gate: unwrap/expect/panic detected",
        command: "cargo clippy -- -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic",
    },
    ShellGate {
        pass_label: "Exhaustive Match",
        fail_label: "Exhaustive Match",
        dimension: "fp-gate-exhaustive",
        severity: None,
        title: "FP Gate: wildcard enum match arms",
        command: "cargo clippy -- -D clippy::wildcard_enum_match_arm",
    },
    ShellGate {
        pass_label: "Format",
        fail_label: "Format",
        dimension: "fp-gate-format",
        severity: Some("MINOR"),
        title: "FP Gate: code not formatted",
        command: "cargo fmt --check",
    },
    ShellGate {
        pass_label: "Lint",
        fail_label: "Lint",
        dimension: "fp-gate-lint",
        severity: None,
        title: "FP Gate: clippy warnings",
        command: "cargo clippy -- -D warnings",
    },
    ShellGate {
        pass_label: "Tests",
        fail_label: "Tests",
        dimension: "fp-gate-tests",
        severity: Some("CRITICAL"),
        title: "FP Gate: tests failing",
        command: "cargo test",
    },
];

const GLEAM_GATES: [ShellGate<'static>; 3] = [
    ShellGate {
        pass_label: "Format (Gleam)",
        fail_label: "Format (Gleam)",
        dimension: "fp-gate-format",
        severity: Some("MINOR"),
        title: "FP Gate: Gleam code not formatted",
        command: "gleam format --check",
    },
    ShellGate {
        pass_label: "Build (Gleam)",
        fail_label: "Build (Gleam)",
        dimension: "fp-gate-lint",
        severity: None,
        title: "FP Gate: Gleam build fails",
        command: "gleam build",
    },
    ShellGate {
        pass_label: "Tests (Gleam)",
        fail_label: "Tests (Gleam)",
        dimension: "fp-gate-tests",
        severity: Some("CRITICAL"),
        title: "FP Gate: Gleam tests failing",
        command: "gleam test",
    },
];

const DRY_GATE: ShellGate<'static> = ShellGate {
    pass_label: "DRY",
    fail_label: "DRY violations",
    dimension: "quality-dry",
    severity: None,
    title: "DRY violations detected",
    command: "cargo clippy -- -D clippy::redundant_clone -D clippy::manual_map -D clippy::unnecessary_wraps",
};

fn tarpaulin_gate(gate: &Gate<'_>, quoted: &str) -> Result<()> {
    let run = shell(&format!(
        "cd {quoted} && cargo tarpaulin --skip-clean --out json 2>/dev/null"
    ));
    if run.exit != 0 {
        println!("  SKIP: tarpaulin not available");
        return Ok(());
    }
    let Some(coverage) = serde_json::from_str::<Value>(&run.stdout)
        .ok()
        .and_then(|data| data.get("coverage").and_then(Value::as_f64))
    else {
        return Ok(());
    };
    let shown = flt(coverage);
    if coverage < 80.0 {
        println!("  FAIL: Test Coverage ({shown}% < 80%)");
        gate.fail(&Failure {
            dimension: "fp-gate-coverage",
            severity: None,
            title: &format!("FP Gate: coverage {shown}% < 80%"),
            cmd: &format!("cd {quoted} && cargo tarpaulin --skip-clean --fail-under 80"),
            actual_exit: 1,
            stdout: "",
            stderr: &format!("Coverage: {shown}%"),
        })
    } else {
        println!("  PASS: Test Coverage ({shown}%)");
        gate.pass("fp-gate-coverage")
    }
}

/// Deterministic code-quality checks; each failure is a survivor.
pub fn quality_gate(task_id: &str, project_dir: &str, severity: &str) -> Result<()> {
    require_active_generation(&read_task(task_id)?, "quality-gate")?;
    let dir = expand_dir(project_dir);
    let quoted = sh_quote(&dir);
    let lang = detect_lang(&dir);
    let gate = Gate { task_id, severity };

    println!("QUALITY GATES");
    println!("{RULE}");
    println!("  Project: {dir}");
    println!("  Language: {}", lang.name());
    println!();
    println!("FP Gates:");
    match lang {
        Lang::Rust => {
            for spec in &RUST_FP_GATES {
                run_shell_gate(&gate, &quoted, spec)?;
            }
            tarpaulin_gate(&gate, &quoted)?;
        }
        Lang::Gleam => {
            for spec in &GLEAM_GATES {
                run_shell_gate(&gate, &quoted, spec)?;
            }
        }
        Lang::Python | Lang::Node | Lang::Unknown => {}
    }
    if lang == Lang::Rust {
        println!();
        println!("DRY Check:");
        run_shell_gate(&gate, &quoted, &DRY_GATE)?;
    }

    println!();
    println!("Test Quality:");
    match tokei(&quoted) {
        None => println!("  SKIP: tokei not available"),
        Some(loc) => ratio_gate(&gate, &quoted, &loc, "quality-test-coverage", None)?,
    }
    println!();
    println!("QUALITY GATES COMPLETE");
    Ok(())
}

/// Test-to-code ratio must reach 0.5; the locked check re-measures it.
fn ratio_gate(
    gate: &Gate<'_>,
    quoted: &str,
    loc: &Loc,
    dimension: &str,
    severity: Option<&str>,
) -> Result<()> {
    let value = loc.test_ratio();
    let ratio = flt(value);
    if value < 0.5 {
        println!("  FAIL: Test-to-code ratio {ratio} < 0.5");
        gate.fail(&Failure {
            dimension,
            severity,
            title: &format!("Test-to-code ratio {ratio} < 0.5"),
            cmd: &format!("skill-tools redqueen check-ratio {quoted} --kind test --min 0.5"),
            actual_exit: 1,
            stdout: "",
            stderr: &format!("ratio={ratio}"),
        })
    } else {
        println!("  PASS: Test-to-code ratio {ratio}");
        gate.pass(dimension)
    }
}

// ── fowler-review ─────────────────────────────────────────────────────────────

struct Violation {
    file: String,
    function: String,
    metric: &'static str,
    value: f64,
    threshold: i64,
}

fn rca_documents(raw: &str) -> Vec<Value> {
    serde_json::Deserializer::from_str(raw)
        .into_iter::<Value>()
        .map_while(Result::ok)
        .flat_map(|doc| match doc {
            Value::Array(items) => items,
            other => vec![other],
        })
        .collect()
}

/// Functions over the complexity, length or nesting thresholds in rust-code-analysis output.
fn rca_violations(raw: &str, limits: &Thresholds) -> Vec<Violation> {
    let mut found = Vec::new();
    for doc in rca_documents(raw) {
        let file = doc.get("name").and_then(Value::as_str).unwrap_or("unknown");
        for space in doc
            .get("spaces")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let function = space
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let metric = |group: &str, key: &str| {
                space
                    .get("metrics")
                    .and_then(|m| m.get(group))
                    .and_then(|g| g.get(key))
                    .and_then(Value::as_f64)
            };
            for (name, value, threshold) in [
                ("cyclomatic", metric("cyclomatic", "sum"), limits.complexity),
                ("fn_length", metric("loc", "sloc"), limits.fn_length),
                ("nesting", metric("nesting", "max"), limits.nesting),
            ] {
                #[allow(clippy::cast_precision_loss)]
                if let Some(value) = value.filter(|v| *v > threshold as f64) {
                    found.push(Violation {
                        file: file.to_owned(),
                        function: function.to_owned(),
                        metric: name,
                        value,
                        threshold,
                    });
                }
            }
        }
    }
    found
}

fn structural_analysis(gate: &Gate<'_>, quoted: &str, limits: &Thresholds) -> Result<()> {
    println!("4a. Structural Analysis (rust-code-analysis-cli):");
    if which("rust-code-analysis-cli").is_none() {
        println!("  SKIP: rust-code-analysis-cli not installed");
        return Ok(());
    }
    let run = shell(&format!(
        "rust-code-analysis-cli -p {quoted}/src -O json 2>/dev/null"
    ));
    if run.exit != 0 {
        println!("  SKIP: rust-code-analysis-cli failed or no src/");
        return Ok(());
    }
    let violations = rca_violations(&run.stdout, limits);
    for v in &violations {
        let dimension = format!("fowler-{}", v.metric.replacen('_', "-", 1));
        let title = format!(
            "{} in {}: {}={} > {}",
            v.function,
            v.file,
            v.metric,
            flt(v.value),
            v.threshold
        );
        println!("  FAIL: {title}");
        let cmd = format!(
            "rust-code-analysis-cli -p {quoted}/src -O json | grep -q '\"{}\"'",
            v.function
        );
        gate.fail_plain(&dimension, None, &title, &cmd)?;
    }
    if violations.is_empty() {
        println!("  PASS: All functions within thresholds");
    }
    Ok(())
}

fn ast_patterns(gate: &Gate<'_>, quoted: &str, lang: Lang) -> Result<()> {
    println!();
    println!("4b. AST Pattern Matching (ast-grep):");
    let Some(sg) = which("ast-grep")
        .or_else(|| which("sg"))
        .filter(|_| lang == Lang::Rust)
    else {
        println!("  SKIP: ast-grep not installed or not Rust");
        return Ok(());
    };
    let sg = sg_quote(&sg);
    for (pattern, dimension, title) in [
        ("$X.unwrap()", "fowler-unwrap", ".unwrap() calls"),
        ("$X.expect($MSG)", "fowler-expect", ".expect() calls"),
        ("todo!()", "fowler-todo", "todo!() macros"),
        ("unimplemented!()", "fowler-todo", "unimplemented!() macros"),
    ] {
        let run = shell(&format!(
            "{sg} --pattern '{pattern}' --json {quoted}/src/ 2>/dev/null"
        ));
        let matches = if run.exit == 0 && run.stdout.trim().len() > 2 {
            serde_json::from_str::<Value>(&run.stdout)
                .ok()
                .and_then(|data| data.as_array().map(Vec::len))
                .unwrap_or(0)
        } else {
            0
        };
        if matches > 0 {
            println!("  FAIL: {title} — {matches} matches");
            let cmd = format!(
                "{sg} --pattern '{pattern}' {quoted}/src/ 2>/dev/null | wc -l | xargs test 0 -eq"
            );
            gate.fail_plain(dimension, None, &format!("{title}: {matches} found"), &cmd)?;
        } else {
            println!("  PASS: {title}");
            gate.pass(dimension)?;
        }
    }
    Ok(())
}

fn sg_quote(path: &std::path::Path) -> String {
    sh_quote(&path.to_string_lossy())
}

fn extended_clippy(gate: &Gate<'_>, quoted: &str) -> Result<()> {
    println!();
    println!("4c. Clippy Extended Checks:");
    for (flags, dimension, title) in [
        (
            "-D dead_code -D unused_imports",
            "fowler-dead-code",
            "Dead code / unused imports",
        ),
        (
            "-D clippy::redundant_clone -D clippy::manual_map",
            "fowler-dry",
            "DRY violations",
        ),
        (
            "-D clippy::unwrap_used -D clippy::expect_used",
            "fowler-error-handling",
            "Error handling (unwrap/expect)",
        ),
        (
            "-D clippy::wildcard_enum_match_arm",
            "fowler-exhaustive",
            "Wildcard enum matches",
        ),
    ] {
        let command = format!("cargo clippy -- {flags}");
        run_shell_gate(
            gate,
            quoted,
            &ShellGate {
                pass_label: title,
                fail_label: title,
                dimension,
                severity: None,
                title,
                command: &command,
            },
        )?;
    }
    Ok(())
}

fn rust_files(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = roots
        .iter()
        .flat_map(|root| WalkDir::new(root).into_iter().filter_map(Result::ok))
        .filter(|entry| {
            entry.file_type().is_file() && entry.path().extension().is_some_and(|ext| ext == "rs")
        })
        .map(walkdir::DirEntry::into_path)
        .collect();
    files.sort();
    files
}

/// Lines across `files` matching `pattern` (the `rg -c` totals, summed).
fn matching_lines(files: &[PathBuf], pattern: &str) -> usize {
    let Ok(re) = Regex::new(pattern) else {
        return 0;
    };
    files
        .iter()
        .filter_map(|file| fs::read_to_string(file).ok())
        .map(|text| text.lines().filter(|line| re.is_match(line)).count())
        .sum()
}

fn test_review(gate: &Gate<'_>, dir: &str, quoted: &str, limits: &Thresholds) -> Result<()> {
    println!();
    println!("4d. Test Code Review:");
    no_assertion_files(gate, dir)?;
    if let Some(loc) = tokei(quoted) {
        ratio_gate(gate, quoted, &loc, "fowler-test-ratio", None)?;
    }
    coverage_threshold(gate, quoted, limits.coverage)?;

    let tests_dir = PathBuf::from(dir).join("tests");
    let test_files = rust_files(std::slice::from_ref(&tests_dir));
    if tests_dir.is_dir() {
        happy_path(gate, quoted, &test_files)?;
    }
    smell(
        gate,
        &test_files,
        quoted,
        "sleep",
        "sleep|thread::sleep|tokio::time::sleep",
        "fowler-test-flaky",
        |count| format!("WARN: {count} sleep calls in tests (flaky risk)"),
        |count| format!("{count} sleep calls in tests"),
    )?;
    smell(
        gate,
        &test_files,
        quoted,
        "static mut|lazy_static|once_cell.*Mutex",
        "static mut|lazy_static|once_cell.*Mutex",
        "fowler-test-isolation",
        |count| format!("WARN: {count} shared state patterns in tests"),
        |count| format!("{count} shared state patterns in tests"),
    )
}

/// Test modules with `#[test]` functions but not a single assertion.
fn no_assertion_files(gate: &Gate<'_>, dir: &str) -> Result<()> {
    let roots = [
        PathBuf::from(dir).join("tests"),
        PathBuf::from(dir).join("src"),
    ];
    for file in rust_files(&roots).into_iter().take(50) {
        let single = [file.clone()];
        let test_fns = matching_lines(&single, r"#\[test\]");
        if test_fns == 0 {
            continue;
        }
        if matching_lines(&single, "assert") > 0 {
            gate.pass("fowler-test-no-assert")?;
            continue;
        }
        let shown = file.to_string_lossy().replacen(dir, ".", 1);
        println!("  FAIL: No assertions in {shown} ({test_fns} test fns)");
        gate.fail_plain(
            "fowler-test-no-assert",
            None,
            &format!("No assertions in {shown}"),
            &format!(
                "rg -c 'assert' {} | xargs test 0 -lt",
                sh_quote(&file.to_string_lossy())
            ),
        )?;
    }
    Ok(())
}

fn coverage_threshold(gate: &Gate<'_>, quoted: &str, limit: f64) -> Result<()> {
    let threshold = flt(limit);
    let run = shell(&format!(
        "cd {quoted} && cargo llvm-cov --json --fail-under-lines {threshold} 2>/dev/null"
    ));
    if run.exit == 0 {
        println!("  PASS: Test coverage >= {threshold}%");
        return gate.pass("fowler-test-coverage");
    }
    if which("cargo-llvm-cov").is_none() {
        println!("  SKIP: cargo-llvm-cov not installed");
        return Ok(());
    }
    println!("  FAIL: Test coverage below {threshold}%");
    gate.fail(&Failure {
        dimension: "fowler-test-coverage",
        severity: None,
        title: &format!("Test coverage below {threshold}%"),
        cmd: &format!("cd {quoted} && cargo llvm-cov --fail-under-lines {threshold}"),
        actual_exit: run.exit,
        stdout: "",
        stderr: &truncate(&run.stderr, 300),
    })
}

/// More than five tests with fewer than 30% touching an error path is "happy path only".
fn happy_path(gate: &Gate<'_>, quoted: &str, test_files: &[PathBuf]) -> Result<()> {
    let tests = matching_lines(test_files, r"#\[test\]");
    let errors = matching_lines(test_files, r"Err|Error|panic|should_fail|expect_err");
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let minimum = (tests as f64 * 0.3).round() as usize;
    if tests > 5 && errors < minimum {
        println!("  FAIL: Happy path only — {errors}/{tests} test error paths");
        gate.fail_plain(
            "fowler-test-happy-only",
            Some("MINOR"),
            &format!("Happy path only: {errors}/{tests} error paths"),
            &format!("rg -c 'Err|Error|panic|should_fail|expect_err' {quoted}/tests/ 2>/dev/null | paste -sd+ | bc"),
        )
    } else if tests > 0 {
        println!("  PASS: Error paths covered {errors}/{tests}");
        gate.pass("fowler-test-happy-only")
    } else {
        Ok(())
    }
}

/// A MINOR smell recorded when `pattern` appears in test code.
#[allow(clippy::too_many_arguments)]
fn smell(
    gate: &Gate<'_>,
    test_files: &[PathBuf],
    quoted: &str,
    pattern: &str,
    locked_pattern: &str,
    dimension: &str,
    warn: impl Fn(usize) -> String,
    title: impl Fn(usize) -> String,
) -> Result<()> {
    let count = matching_lines(test_files, pattern);
    if count == 0 {
        return Ok(());
    }
    println!("  {}", warn(count));
    gate.fail_plain(
        dimension,
        Some("MINOR"),
        &title(count),
        &format!("! rg -q '{locked_pattern}' {quoted}/tests/"),
    )
}

fn supply_chain(gate: &Gate<'_>, quoted: &str) -> Result<()> {
    println!();
    println!("4e. Security & Supply Chain:");
    for (command, dimension, title, tool) in [
        (
            "cargo geiger --forbid-only --output-format json",
            "fowler-unsafe",
            "Unsafe code (geiger)",
            "cargo-geiger",
        ),
        (
            "cargo audit --json",
            "fowler-security",
            "Security vulnerabilities",
            "cargo-audit",
        ),
        (
            "cargo udeps --output json 2>&1",
            "fowler-unused-deps",
            "Unused dependencies",
            "cargo-udeps",
        ),
        (
            "cargo deny check 2>&1",
            "fowler-licenses",
            "License issues",
            "cargo-deny",
        ),
    ] {
        if which(tool).is_none() {
            println!("  SKIP: {tool} not installed");
            continue;
        }
        run_shell_gate(
            gate,
            quoted,
            &ShellGate {
                pass_label: title,
                fail_label: title,
                dimension,
                severity: None,
                title,
                command,
            },
        )?;
    }
    Ok(())
}

fn loc_metrics(gate: &Gate<'_>, dir: &str, quoted: &str, limits: &Thresholds) -> Result<()> {
    println!();
    println!("4f. LOC Metrics & File Size:");
    let Some(loc) = tokei(quoted) else {
        println!("  SKIP: tokei not available");
        return Ok(());
    };
    for (name, lines) in &loc.files {
        if *lines <= limits.file_length {
            continue;
        }
        let short = name.replacen(dir, ".", 1);
        println!("  FAIL: {short} is {lines} lines > {}", limits.file_length);
        gate.fail_plain(
            "fowler-file-size",
            Some("MINOR"),
            &format!("{short} is {lines} lines"),
            &format!("wc -l < '{name}' | xargs test {} -ge", limits.file_length),
        )?;
    }
    if loc.src_lines > 0 {
        let value = loc.comment_ratio();
        let ratio = flt(value);
        if value < 0.05 {
            println!("  FAIL: Comment ratio {ratio} < 5%");
            gate.fail_plain(
                "fowler-documentation",
                Some("OBSERVATION"),
                &format!("Comment ratio {ratio} < 5%"),
                &format!("skill-tools redqueen check-ratio {quoted} --kind comment --min 0.05"),
            )?;
        } else {
            println!("  PASS: Comment ratio {ratio}");
            gate.pass("fowler-documentation")?;
        }
    }
    Ok(())
}

/// Martin Fowler code + test quality review using real AST and analysis tools.
pub fn fowler_review(
    task_id: &str,
    project_dir: &str,
    severity: &str,
    limits: &Thresholds,
) -> Result<()> {
    require_active_generation(&read_task(task_id)?, "fowler-review")?;
    let dir = expand_dir(project_dir);
    let quoted = sh_quote(&dir);
    let lang = detect_lang(&dir);
    let gate = Gate { task_id, severity };

    println!("FOWLER REVIEW — Source + Test Quality");
    println!("{RULE}");
    println!("  Project: {dir}");
    println!("  Language: {}", lang.name());
    println!(
        "  Thresholds: complexity={} fn_length={} file_length={} nesting={} coverage={}%",
        limits.complexity,
        limits.fn_length,
        limits.file_length,
        limits.nesting,
        flt(limits.coverage)
    );
    println!();

    structural_analysis(&gate, &quoted, limits)?;
    if lang == Lang::Rust {
        run_shell_gate(
            &gate,
            &quoted,
            &ShellGate {
                pass_label: "Cognitive complexity",
                fail_label: "Cognitive complexity (clippy)",
                dimension: "fowler-cognitive",
                severity: None,
                title: "Cognitive complexity too high",
                command: "cargo clippy -- -D clippy::cognitive_complexity",
            },
        )?;
    }
    ast_patterns(&gate, &quoted, lang)?;
    if lang == Lang::Rust {
        extended_clippy(&gate, &quoted)?;
        test_review(&gate, &dir, &quoted, limits)?;
        supply_chain(&gate, &quoted)?;
    } else {
        println!();
        println!("4d. Test Code Review:");
    }
    loc_metrics(&gate, &dir, &quoted, limits)?;
    println!();
    println!("FOWLER REVIEW COMPLETE");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokei_json_splits_test_and_source_lines() {
        let raw = r#"{"Rust":{"code":100,"comments":10,"reports":[
            {"name":"src/a.rs","stats":{"code":60}},
            {"name":"tests/b.rs","stats":{"code":40}}]},
            "Total":{"code":100,"comments":10}}"#;
        let loc = parse_tokei(raw).unwrap_or_else(|| unreachable!());
        assert_eq!(loc.src_lines, 100);
        assert_eq!(loc.test_lines, 40);
        assert_eq!(loc.test_ratio(), 0.4);
        assert_eq!(loc.comment_ratio(), 0.1);
        assert_eq!(loc.files.len(), 2);
    }

    #[test]
    fn rca_output_over_limits_is_reported_even_when_concatenated() {
        let raw = r#"{"name":"a.rs","spaces":[{"name":"big","metrics":{"cyclomatic":{"sum":20},"loc":{"sloc":10},"nesting":{"max":1}}}]}
{"name":"b.rs","spaces":[{"name":"ok","metrics":{"cyclomatic":{"sum":1},"loc":{"sloc":10},"nesting":{"max":9}}}]}"#;
        let limits = Thresholds {
            complexity: 15,
            fn_length: 59,
            file_length: 1000,
            nesting: 4,
            coverage: 80.0,
        };
        let found: Vec<(String, &str)> = rca_violations(raw, &limits)
            .into_iter()
            .map(|v| (v.function, v.metric))
            .collect();
        assert_eq!(
            found,
            vec![
                ("big".to_owned(), "cyclomatic"),
                ("ok".to_owned(), "nesting")
            ]
        );
    }
}
