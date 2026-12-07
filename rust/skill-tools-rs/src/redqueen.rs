//! Native replacement for the retired `liza-advanced.nu`: the deterministic Red Queen state machine.
//!
//! State is a YAML blackboard (`~/.local/share/liza/blackboard.yml`); gates are pure field checks;
//! the `done_when` list is the append-only ratchet; selection is exit-code comparison; beads are
//! filed at survivor selection. AI generates test commands, everything else is deterministic.

use std::process::Command as Process;

use anyhow::{Result, bail};
use clap::Subcommand;
use serde_json::{Value, json};

use crate::planner::now_timestamp;
use crate::redqueen_board::{
    Survivor, append_done_when, assert_can_merge, assert_can_review, assert_can_submit,
    assert_no_test_weakening, empty_blackboard, load, new_task, put_task, read_task, record_bead,
    record_discard, record_survivor, require_active_generation, save, set_field, update_task,
};
use crate::redqueen_logic::{
    bool_of, int_of, list_of, severity_to_priority, shell, should_reawaken, str_of, truncate,
};
use crate::redqueen_mine::spec_mine;
use crate::redqueen_mutate::mutate;
use crate::redqueen_quality::{Thresholds, fowler_review, quality_gate};
use crate::redqueen_report as report;

pub const RULE: &str = "═══════════════════════════════════════════════════════════════";

#[derive(Subcommand)]
pub enum RedQueenCommand {
    /// Initialize the blackboard
    Init,
    /// Reset the blackboard (destructive)
    Reset,
    /// Add a task
    TaskAdd {
        task_id: String,
        #[arg(long = "spec_ref", alias = "spec-ref", default_value = "")]
        spec_ref: String,
        #[arg(long, default_value = "")]
        champion: String,
    },
    /// Lock a done_when check (append-only ratchet)
    TaskAddCheck {
        task_id: String,
        cmd: String,
        #[arg(
            long = "expect_exit",
            alias = "expect-exit",
            default_value_t = 0,
            allow_negative_numbers = true
        )]
        expect_exit: i64,
        #[arg(long, default_value = "contract")]
        dimension: String,
        #[arg(long, default_value_t = -1, allow_negative_numbers = true)]
        generation: i64,
        #[arg(long, default_value = "MAJOR")]
        severity: String,
    },
    /// Claim a task (UNCLAIMED -> IN_PROGRESS)
    Claim { task_id: String, agent_id: String },
    /// Start a new generation
    GenStart { task_id: String },
    /// Record a survivor (bug found): lock regression, update landscape, file bead
    GenSurvivor {
        task_id: String,
        dimension: String,
        cmd: String,
        #[arg(
            long = "expect_exit",
            alias = "expect-exit",
            default_value_t = 0,
            allow_negative_numbers = true
        )]
        expect_exit: i64,
        #[arg(long, default_value = "MAJOR")]
        severity: String,
        #[arg(long, default_value = "")]
        title: String,
        #[arg(long, default_value = "")]
        stdout: String,
        #[arg(long, default_value = "")]
        stderr: String,
        #[arg(long = "actual_exit", alias = "actual-exit", default_value_t = -1, allow_negative_numbers = true)]
        actual_exit: i64,
    },
    /// Record a discard (test passed, no bug)
    GenDiscard { task_id: String, dimension: String },
    /// End a generation and track zero-survivor streaks
    GenEnd {
        task_id: String,
        #[arg(
            long = "survivors_this_gen",
            alias = "survivors-this-gen",
            default_value_t = 0,
            allow_negative_numbers = true
        )]
        survivors_this_gen: i64,
    },
    /// Check whether equilibrium was reached (exit 0 yes, 1 no)
    Equilibrium { task_id: String },
    /// Lock a regression test (verified failing on current code unless --force)
    Regress {
        task_id: String,
        cmd: String,
        #[arg(
            long = "expect_exit",
            alias = "expect-exit",
            default_value_t = 0,
            allow_negative_numbers = true
        )]
        expect_exit: i64,
        #[arg(long, default_value = "regression")]
        dimension: String,
        #[arg(long, default_value = "MAJOR")]
        severity: String,
        /// Skip champion/candidate verification
        #[arg(long)]
        force: bool,
    },
    /// Submit for review (IN_PROGRESS -> READY_FOR_REVIEW)
    CoderSubmit { task_id: String, agent_id: String },
    /// Run ALL done_when checks (the ratchet); exit 1 when broken
    Validate { task_id: String },
    /// Approve a task (READY_FOR_REVIEW -> APPROVED)
    Approve { task_id: String },
    /// Reject a task (READY_FOR_REVIEW -> IN_PROGRESS)
    Reject {
        task_id: String,
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// Merge a task (APPROVED -> MERGED)
    Merge { task_id: String },
    /// Fail when the working-copy diff touches test files
    AssertNoTestWeakening {
        #[arg(long = "allow-tests")]
        allow_tests: bool,
    },
    /// Show task state
    Show {
        #[arg(long, default_value = "")]
        task: String,
    },
    /// List findings for a task
    Findings {
        task_id: String,
        #[arg(long, default_value = "")]
        severity: String,
    },
    /// Show the permanent done_when entries
    Lineage { task_id: String },
    /// Full Red Queen verdict
    Verdict { task_id: String },
    /// Export a task as JSON
    ExportJson { task_id: String },
    /// Next-generation allocation advice
    Allocate { task_id: String },
    /// Fitness landscape and crown status
    Landscape { task_id: String },
    /// Kill rate and lethality per dimension
    Carnage { task_id: String },
    /// Replay ALL predecessors (every done_when check)
    LineageReplay { task_id: String },
    /// Auto-promote severity for dimensions with consecutive survivors
    Escalate { task_id: String },
    /// Run cargo-mutants and record uncaught mutants as survivors
    Mutate {
        task_id: String,
        project_dir: String,
        #[arg(long, default_value = "")]
        file: String,
        #[arg(long, default_value = "")]
        function: String,
        #[arg(long, default_value_t = 300)]
        timeout: i64,
        #[arg(long, default_value = "MAJOR")]
        severity: String,
    },
    /// Mine a project's README, --help, doc tests and debt markers into permanent checks
    SpecMine {
        task_id: String,
        project_dir: String,
        #[arg(long, default_value = "")]
        bin: String,
        #[arg(long, default_value = "")]
        readme: String,
        #[arg(long, default_value = "MINOR")]
        severity: String,
    },
    /// FP, DRY, coverage and test-ratio gates
    QualityGate {
        task_id: String,
        project_dir: String,
        #[arg(long, default_value = "MAJOR")]
        severity: String,
    },
    /// Source and test quality review with real analysis tools
    FowlerReview {
        task_id: String,
        project_dir: String,
        #[arg(long, default_value = "MAJOR")]
        severity: String,
        #[arg(long = "complexity-threshold", default_value_t = 15)]
        complexity_threshold: i64,
        #[arg(long = "fn-length-threshold", default_value_t = 59)]
        fn_length_threshold: i64,
        #[arg(long = "file-length-threshold", default_value_t = 1000)]
        file_length_threshold: i64,
        #[arg(long = "nesting-threshold", default_value_t = 4)]
        nesting_threshold: i64,
        #[arg(long = "coverage-threshold", default_value_t = 80.0)]
        coverage_threshold: f64,
    },
    /// Exit 0 when the project's test-to-code (or comment-to-code) ratio meets a minimum
    CheckRatio {
        project_dir: String,
        /// `test` (test lines / code lines) or `comment` (comment lines / code lines)
        #[arg(long, default_value = "test")]
        kind: String,
        #[arg(long, default_value_t = 0.5)]
        min: f64,
    },
}

/// Run one command; the value is the process exit code.
pub fn run(command: RedQueenCommand) -> Result<u8> {
    use RedQueenCommand as C;
    match command {
        C::Init => init(),
        C::Reset => reset(),
        C::TaskAdd {
            task_id,
            spec_ref,
            champion,
        } => task_add(&task_id, &spec_ref, &champion),
        C::TaskAddCheck {
            task_id,
            cmd,
            expect_exit,
            dimension,
            generation,
            severity,
        } => task_add_check(
            &task_id,
            &cmd,
            expect_exit,
            &dimension,
            generation,
            &severity,
        ),
        C::Claim { task_id, agent_id } => claim(&task_id, &agent_id),
        C::GenStart { task_id } => gen_start(&task_id),
        C::GenSurvivor {
            task_id,
            dimension,
            cmd,
            expect_exit,
            severity,
            title,
            stdout,
            stderr,
            actual_exit,
        } => gen_survivor(
            &task_id,
            &Survivor {
                dimension: &dimension,
                severity: &severity,
                title: &title,
                cmd: &cmd,
                expect_exit,
                actual_exit,
                stdout: &stdout,
                stderr: &stderr,
            },
        ),
        C::GenDiscard { task_id, dimension } => gen_discard(&task_id, &dimension),
        C::GenEnd {
            task_id,
            survivors_this_gen,
        } => gen_end(&task_id, survivors_this_gen),
        C::Equilibrium { task_id } => equilibrium(&task_id),
        C::Regress {
            task_id,
            cmd,
            expect_exit,
            dimension,
            severity,
            force,
        } => regress(&task_id, &cmd, expect_exit, &dimension, &severity, force),
        C::CoderSubmit { task_id, agent_id } => coder_submit(&task_id, &agent_id),
        C::Validate { task_id } => validate(&task_id),
        C::Approve { task_id } => approve(&task_id),
        C::Reject { task_id, reason } => reject(&task_id, &reason),
        C::Merge { task_id } => merge(&task_id),
        C::AssertNoTestWeakening { allow_tests } => assert_no_weakening(allow_tests),
        C::Show { task } => report::show(&task).map(|()| 0),
        C::Findings { task_id, severity } => report::findings(&task_id, &severity).map(|()| 0),
        C::Lineage { task_id } => report::lineage(&task_id).map(|()| 0),
        C::Verdict { task_id } => report::verdict(&task_id).map(|()| 0),
        C::ExportJson { task_id } => report::export_json(&task_id).map(|()| 0),
        C::Allocate { task_id } => report::allocate(&task_id).map(|()| 0),
        C::Landscape { task_id } => report::landscape(&task_id).map(|()| 0),
        C::Carnage { task_id } => report::carnage(&task_id).map(|()| 0),
        C::LineageReplay { task_id } => report::lineage_replay(&task_id).map(|()| 0),
        C::Escalate { task_id } => report::escalate(&task_id).map(|()| 0),
        C::Mutate {
            task_id,
            project_dir,
            file,
            function,
            timeout,
            severity,
        } => mutate(&task_id, &project_dir, &file, &function, timeout, &severity).map(|()| 0),
        C::SpecMine {
            task_id,
            project_dir,
            bin,
            readme,
            severity,
        } => spec_mine(&task_id, &project_dir, &bin, &readme, &severity).map(|()| 0),
        C::QualityGate {
            task_id,
            project_dir,
            severity,
        } => quality_gate(&task_id, &project_dir, &severity).map(|()| 0),
        C::FowlerReview {
            task_id,
            project_dir,
            severity,
            complexity_threshold,
            fn_length_threshold,
            file_length_threshold,
            nesting_threshold,
            coverage_threshold,
        } => fowler_review(
            &task_id,
            &project_dir,
            &severity,
            &Thresholds {
                complexity: complexity_threshold,
                fn_length: fn_length_threshold,
                file_length: file_length_threshold,
                nesting: nesting_threshold,
                coverage: coverage_threshold,
            },
        )
        .map(|()| 0),
        C::CheckRatio {
            project_dir,
            kind,
            min,
        } => Ok(crate::redqueen_quality::check_ratio(
            &project_dir,
            &kind,
            min,
        )),
    }
}

// ── lifecycle ─────────────────────────────────────────────────────────────────

fn init() -> Result<u8> {
    if crate::redqueen_board::blackboard_path().exists() {
        println!("Blackboard already exists");
    } else {
        save(&empty_blackboard())?;
        println!("Blackboard initialized");
    }
    Ok(0)
}

fn reset() -> Result<u8> {
    save(&empty_blackboard())?;
    println!("Blackboard reset");
    Ok(0)
}

fn task_add(task_id: &str, spec_ref: &str, champion: &str) -> Result<u8> {
    if task_id.trim().is_empty() {
        bail!("GATE BLOCKED task-add: task_id cannot be empty");
    }
    let mut blackboard = load()?;
    if blackboard
        .get("tasks")
        .and_then(|tasks| tasks.get(task_id))
        .is_some()
    {
        bail!(
            "GATE BLOCKED task-add: task '{task_id}' already exists. Use 'reset' to start fresh."
        );
    }
    put_task(&mut blackboard, task_id, new_task(spec_ref, champion))?;
    save(&blackboard)?;
    println!("Task '{task_id}' added [champion={champion}]");
    Ok(0)
}

fn check_record(
    cmd: &str,
    expect_exit: i64,
    dimension: &str,
    generation: i64,
    severity: &str,
) -> Value {
    json!({
        "cmd": cmd,
        "expect_exit": expect_exit,
        "dimension": dimension,
        "generation": generation,
        "severity": severity,
        "added_at": now_timestamp(),
    })
}

fn task_add_check(
    task_id: &str,
    cmd: &str,
    expect_exit: i64,
    dimension: &str,
    generation: i64,
    severity: &str,
) -> Result<u8> {
    if cmd.trim().is_empty() {
        bail!("GATE BLOCKED task-add-check: cmd cannot be empty");
    }
    update_task(task_id, |task| {
        let status = str_of(task, "status");
        if status == "MERGED" || status == "APPROVED" {
            bail!("GATE BLOCKED task-add-check: task is '{status}' — cannot modify post-approval");
        }
        let generation = if generation == -1 {
            int_of(task, "generation")
        } else {
            generation
        };
        append_done_when(
            task,
            check_record(cmd, expect_exit, dimension, generation, severity),
        )
    })?;
    println!("CHECK LOCKED: {cmd} [expect_exit={expect_exit}, dim={dimension}, sev={severity}]");
    Ok(0)
}

fn claim(task_id: &str, agent_id: &str) -> Result<u8> {
    if agent_id.trim().is_empty() {
        bail!("GATE BLOCKED claim: agent_id cannot be empty");
    }
    update_task(task_id, |task| {
        if str_of(task, "status") != "UNCLAIMED" {
            bail!(
                "Cannot claim: status is {}, expected UNCLAIMED",
                str_of(task, "status")
            );
        }
        set_field(task, "status", json!("IN_PROGRESS"));
        set_field(task, "agent_id", json!(agent_id));
        Ok(())
    })?;
    println!("Task '{task_id}' claimed by {agent_id}");
    Ok(0)
}

fn gen_start(task_id: &str) -> Result<u8> {
    let generation = update_task(task_id, |task| {
        if str_of(task, "status") != "IN_PROGRESS" {
            bail!(
                "GATE BLOCKED gen-start: status is '{}', expected 'IN_PROGRESS'",
                str_of(task, "status")
            );
        }
        if bool_of(task, "gen_active") {
            bail!(
                "GATE BLOCKED gen-start: generation {} is still active — call gen-end first",
                int_of(task, "generation")
            );
        }
        let generation = int_of(task, "generation") + 1;
        set_field(task, "generation", json!(generation));
        set_field(task, "gen_active", json!(true));
        Ok(generation)
    })?;
    println!("Generation {generation} started for '{task_id}'");
    Ok(0)
}

fn gen_survivor(task_id: &str, requested: &Survivor<'_>) -> Result<u8> {
    let title = if requested.title.is_empty() {
        format!("{}: {}", requested.dimension, requested.cmd)
    } else {
        requested.title.to_owned()
    };
    let survivor = &Survivor {
        title: &title,
        ..*requested
    };
    let (finding_id, generation) = update_task(task_id, |task| {
        require_active_generation(task, "gen-survivor")?;
        if survivor.dimension.trim().is_empty() {
            bail!("GATE BLOCKED gen-survivor: dimension cannot be empty");
        }
        let generation = int_of(task, "generation");
        if generation == 0 {
            bail!("GATE BLOCKED gen-survivor: generation is 0 — call gen-start first");
        }
        let id = record_survivor(task, survivor)?;
        Ok((id, generation))
    })?;
    println!("[{finding_id}] {}: {title}", survivor.severity);
    println!("═══════════════════════════════════════════════");
    println!("  Generation:    {generation}");
    println!("  Dimension:     {}", survivor.dimension);
    println!("  Command:       {}", survivor.cmd);
    println!("  Expected Exit: {}", survivor.expect_exit);
    println!("  Actual Exit:   {}", survivor.actual_exit);
    if !survivor.stdout.is_empty() {
        println!("  Stdout:        {}", truncate(survivor.stdout, 200));
    }
    if !survivor.stderr.is_empty() {
        println!("  Stderr:        {}", truncate(survivor.stderr, 200));
    }
    println!("  done_when:     LOCKED");
    println!("═══════════════════════════════════════════════");
    file_bead(task_id, &finding_id, survivor.severity, &title, "")?;
    Ok(0)
}

/// File a bug bead for a finding immediately (never deferred) and track it on the task.
pub fn file_bead(
    task_id: &str,
    finding_id: &str,
    severity: &str,
    title: &str,
    indent: &str,
) -> Result<()> {
    let priority = severity_to_priority(severity);
    let bead_title = format!("[Red Queen] {severity}: {title}");
    println!("{indent}FILING BEAD: {bead_title} [priority={priority}]");
    let outcome = Process::new("bd")
        .args(["create", "--title", &bead_title, "--type", "bug"])
        .arg(format!("--priority={priority}"))
        .output();
    match outcome {
        Ok(out) if out.status.success() => {
            let filed = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            println!("{indent}  BEAD FILED: {filed}");
            update_task(task_id, |task| record_bead(task, finding_id, &filed))?;
        }
        Ok(out) => {
            println!(
                "{indent}  BEAD FAILED: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            println!(
                "{indent}  WARNING: Survivor recorded but bead filing failed. Manual follow-up needed."
            );
        }
        Err(error) => {
            println!("{indent}  BEAD FAILED: {error}");
            println!(
                "{indent}  WARNING: Survivor recorded but bead filing failed. Manual follow-up needed."
            );
        }
    }
    Ok(())
}

fn gen_discard(task_id: &str, dimension: &str) -> Result<u8> {
    let tests_run = update_task(task_id, |task| {
        require_active_generation(task, "gen-discard")?;
        if dimension.trim().is_empty() {
            bail!("GATE BLOCKED gen-discard: dimension cannot be empty");
        }
        Ok(record_discard(task, dimension))
    })?;
    println!("DISCARD in {dimension} tests_run={tests_run}");
    Ok(0)
}

fn gen_end(task_id: &str, survivors_this_gen: i64) -> Result<u8> {
    if survivors_this_gen < 0 {
        bail!(
            "GATE BLOCKED gen-end: survivors_this_gen cannot be negative (got {survivors_this_gen})"
        );
    }
    let (generation, zero_streak, reawakened) = update_task(task_id, |task| {
        require_active_generation(task, "gen-end")?;
        let generation = int_of(task, "generation");
        let mut landscape = task.get("landscape").cloned().unwrap_or_else(|| json!({}));
        let dims: Vec<String> = landscape
            .as_object()
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default();
        for dim in &dims {
            let data = &mut landscape[dim.as_str()];
            let zero = if int_of(data, "last_survivor_gen") == generation {
                0
            } else {
                int_of(data, "zero_gens") + 1
            };
            data["zero_gens"] = json!(zero);
        }
        let zero_streak = if survivors_this_gen == 0 {
            int_of(task, "zero_survivor_gens") + 1
        } else {
            0
        };
        let mut reawakened = Vec::new();
        if generation > 0 && generation % 5 == 0 {
            for dim in &dims {
                let data = &mut landscape[dim.as_str()];
                if should_reawaken(int_of(data, "zero_gens"), generation) {
                    data["zero_gens"] = json!(0);
                    reawakened.push(dim.clone());
                }
            }
        }
        set_field(task, "landscape", landscape);
        set_field(task, "zero_survivor_gens", json!(zero_streak));
        set_field(task, "gen_active", json!(false));
        Ok((generation, zero_streak, reawakened))
    })?;

    if !reawakened.is_empty() {
        println!("╔═══════════════════════════════════════════════╗");
        println!("║  ANTI-STAGNATION: Dimensions reawakened!      ║");
        println!("╚═══════════════════════════════════════════════╝");
        for dim in &reawakened {
            println!("  REAWAKENED: {dim} — the Queen never truly rests");
        }
        println!(
            "Generation {generation} ended: {survivors_this_gen} survivors, zero-streak={zero_streak} [dims reawakened — equilibrium suppressed]"
        );
    } else if zero_streak >= 3 {
        println!("╔═══════════════════════════════════════════════╗");
        println!("║  EQUILIBRIUM: {zero_streak} consecutive zero-survivor gens  ║");
        println!("╚═══════════════════════════════════════════════╝");
    } else if zero_streak >= 2 {
        println!(
            "Generation {generation} ended: {survivors_this_gen} survivors, zero-streak={zero_streak} [need 3 for equilibrium]"
        );
    } else {
        println!(
            "Generation {generation} ended: {survivors_this_gen} survivors, zero-streak={zero_streak}"
        );
    }
    Ok(0)
}

fn equilibrium(task_id: &str) -> Result<u8> {
    let task = read_task(task_id)?;
    let dims = crate::redqueen_logic::dimensions(&task);
    let all_exhausted = !dims.is_empty()
        && dims
            .iter()
            .all(|dim| int_of(&task["landscape"][dim.as_str()], "zero_gens") >= 2);
    let streak = int_of(&task, "zero_survivor_gens");
    // The codebase must prove resilience: 3 consecutive zero-survivor generations AND every dimension exhausted.
    if streak >= 3 && all_exhausted {
        println!("EQUILIBRIUM: YES — Crown defended through sustained resistance");
        println!("  Global zero-survivor streak: {streak}");
        println!("  All dimensions exhausted: {all_exhausted}");
        Ok(0)
    } else {
        println!("EQUILIBRIUM: NO — The Red Queen demands more");
        println!("  Global zero-survivor streak: {streak} [need 3]");
        println!("  All dimensions exhausted: {all_exhausted}");
        if streak >= 2 && !all_exhausted {
            println!("  WARNING: Streak is strong but dimensions remain active — keep attacking");
        }
        Ok(1)
    }
}

fn regress(
    task_id: &str,
    cmd: &str,
    expect_exit: i64,
    dimension: &str,
    severity: &str,
    force: bool,
) -> Result<u8> {
    let task = read_task(task_id)?;
    if str_of(&task, "status") != "IN_PROGRESS" {
        bail!(
            "GATE BLOCKED regress: status is '{}', expected 'IN_PROGRESS'",
            str_of(&task, "status")
        );
    }
    if !force {
        println!("Verifying regression: running on current code, expecting failure...");
        let champion = shell(cmd);
        if champion.exit == expect_exit {
            bail!(
                "Regression verification failed: command already passes on current code, exit={}. Use --force to override.",
                champion.exit
            );
        }
        println!("  Champion exits {} — confirmed failing", champion.exit);
    }
    update_task(task_id, |task| {
        append_done_when(
            task,
            json!({
                "cmd": cmd,
                "expect_exit": expect_exit,
                "dimension": dimension,
                "generation": int_of(task, "generation"),
                "severity": severity,
                "regression": true,
                "added_at": now_timestamp(),
            }),
        )
    })?;
    println!("REGRESSION LOCKED: {cmd} [expect_exit={expect_exit}]");
    Ok(0)
}

fn coder_submit(task_id: &str, agent_id: &str) -> Result<u8> {
    let task = read_task(task_id)?;
    assert_can_submit(&task)?;
    if str_of(&task, "agent_id") != agent_id {
        bail!(
            "GATE BLOCKED coder-submit: agent '{agent_id}' does not match claimed agent '{}'",
            str_of(&task, "agent_id")
        );
    }
    if bool_of(&task, "gen_active") {
        bail!("GATE BLOCKED coder-submit: generation is still active — call gen-end first");
    }
    let sha = Process::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned());
    update_task(task_id, |task| {
        set_field(task, "status", json!("READY_FOR_REVIEW"));
        set_field(task, "commit_sha", json!(sha));
        Ok(())
    })?;
    println!(
        "Task '{task_id}' submitted for review [sha={}]",
        sha.as_deref().unwrap_or("")
    );
    Ok(0)
}

/// Run ALL done_when checks. Every survivor became a permanent check; exit-code comparison only.
fn validate(task_id: &str) -> Result<u8> {
    let task = read_task(task_id)?;
    let checks = list_of(&task, "done_when");
    if checks.is_empty() {
        bail!(
            "GATE BLOCKED validate: no done_when checks exist — the Red Queen demands at least one test before validation"
        );
    }
    println!();
    println!("VALIDATION: Running {} checks — the ratchet", checks.len());
    println!("{RULE}");
    let mut passed = 0_i64;
    let mut failed = Vec::new();
    for check in checks {
        let result = shell(str_of(check, "cmd"));
        let expected = int_of(check, "expect_exit");
        let tag = check
            .get("finding_id")
            .and_then(Value::as_str)
            .map_or_else(String::new, |id| format!(" [{id}]"));
        if result.exit == expected {
            passed += 1;
            println!("  PASS{tag}: {}", str_of(check, "cmd"));
        } else {
            println!(
                "  FAIL{tag}: {} [expected={expected} got={}]",
                str_of(check, "cmd"),
                result.exit
            );
            failed.push(json!({
                "cmd": str_of(check, "cmd"),
                "expected": expected,
                "actual": result.exit,
                "dimension": str_of(check, "dimension"),
                "severity": str_of(check, "severity"),
            }));
        }
    }
    let total = checks.len();
    println!();
    println!("Results: {passed}/{total} passed");
    let all_pass = failed.is_empty();
    update_task(task_id, |task| {
        set_field(
            task,
            "validation_results",
            json!({
                "all_pass": all_pass,
                "passed": passed,
                "total": total,
                "failed": failed,
                "validated_at": now_timestamp(),
            }),
        );
        Ok(())
    })?;
    if all_pass {
        println!("ALL CHECKS PASS — ratchet holds");
        return Ok(0);
    }
    println!();
    println!("RATCHET BROKEN: {} checks failed", failed.len());
    for failure in &failed {
        println!(
            "  {} [{}]: {}",
            str_of(failure, "severity"),
            str_of(failure, "dimension"),
            str_of(failure, "cmd")
        );
    }
    Ok(1)
}

fn approve(task_id: &str) -> Result<u8> {
    update_task(task_id, |task| {
        assert_can_review(task)?;
        if !bool_of(&task["validation_results"], "all_pass") {
            bail!("Cannot approve: validation has failures — ratchet broken");
        }
        set_field(task, "status", json!("APPROVED"));
        set_field(task, "review_decision", json!("APPROVED"));
        Ok(())
    })?;
    println!("Task '{task_id}' APPROVED");
    Ok(0)
}

fn reject(task_id: &str, reason: &str) -> Result<u8> {
    update_task(task_id, |task| {
        assert_can_review(task)?;
        set_field(task, "status", json!("IN_PROGRESS"));
        set_field(
            task,
            "review_decision",
            json!(format!("REJECTED: {reason}")),
        );
        set_field(task, "validation_results", Value::Null);
        Ok(())
    })?;
    println!("Task '{task_id}' REJECTED: {reason} [validation_results cleared — must re-validate]");
    Ok(0)
}

fn merge(task_id: &str) -> Result<u8> {
    update_task(task_id, |task| {
        assert_can_merge(task)?;
        set_field(task, "status", json!("MERGED"));
        Ok(())
    })?;
    println!("Task '{task_id}' MERGED");
    Ok(0)
}

fn changed_files(program: &str, args: &[&str]) -> Option<Vec<String>> {
    let out = Process::new(program).args(args).output().ok()?;
    out.status.success().then(|| {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    })
}

fn assert_no_weakening(allow_tests: bool) -> Result<u8> {
    if allow_tests {
        return Ok(0);
    }
    if let Some(files) = changed_files("git", &["diff", "--name-only", "HEAD"]) {
        assert_no_test_weakening(&files)?;
        println!("No test weakening detected");
    } else if let Some(files) = changed_files("jj", &["diff", "--name-only"]) {
        assert_no_test_weakening(&files)?;
        println!("No test weakening detected (jj)");
    } else {
        println!("Not in a git or jj repo — skipping test weakening check");
    }
    Ok(0)
}
