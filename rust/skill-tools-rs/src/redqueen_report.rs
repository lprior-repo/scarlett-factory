//! Read-only Red Queen views: show, findings, lineage, verdict, landscape, carnage, allocation, replay.

use anyhow::Result;
use serde_json::Value;

use crate::redqueen::RULE;
use crate::redqueen_board::{load, read_task};
use crate::redqueen_logic::{
    bool_of, crown_status, dimension_status, dimensions, escalate_severity, escalation_multiplier,
    fitness, flt, int_of, lethality, list_of, pad, round3, shell, should_reawaken, str_of,
};

fn yaml(value: &Value) -> String {
    serde_saphyr::to_string(value)
        .unwrap_or_default()
        .trim_end()
        .to_owned()
}

fn count_severity(findings: &[Value], severity: &str) -> usize {
    findings
        .iter()
        .filter(|finding| str_of(finding, "severity") == severity)
        .count()
}

pub fn show(task_id: &str) -> Result<()> {
    let blackboard = load()?;
    if !task_id.is_empty() {
        let task = crate::redqueen_board::get_task(&blackboard, task_id)?;
        // Nushell printed the YAML with its own trailing newline, leaving a blank line.
        println!("{}\n", yaml(&task));
        return Ok(());
    }
    let Some(tasks) = blackboard.get("tasks").and_then(Value::as_object) else {
        println!("No tasks");
        return Ok(());
    };
    for (id, task) in tasks {
        let complete = [
            "status",
            "generation",
            "survivors_total",
            "done_when",
            "beads_filed",
        ]
        .iter()
        .all(|key| task.get(key).is_some());
        if complete {
            println!(
                "{id}: status={} gen={} survivors={} lineage={} beads={} crown={}",
                str_of(task, "status"),
                int_of(task, "generation"),
                int_of(task, "survivors_total"),
                list_of(task, "done_when").len(),
                list_of(task, "beads_filed").len(),
                crown_status(task),
            );
        } else {
            println!("{id}: CORRUPTED — missing required fields. Use 'reset' to start fresh.");
        }
    }
    Ok(())
}

pub fn findings(task_id: &str, severity: &str) -> Result<()> {
    let task = read_task(task_id)?;
    let shown: Vec<&Value> = list_of(&task, "findings")
        .iter()
        .filter(|f| severity.is_empty() || str_of(f, "severity") == severity)
        .collect();
    println!("FINDINGS: {} total", shown.len());
    println!("{RULE}");
    for f in shown {
        println!(
            "[{}] {}: {}",
            str_of(f, "id"),
            str_of(f, "severity"),
            str_of(f, "title")
        );
        println!(
            "  Gen: {}  Dim: {}  Cmd: {}",
            int_of(f, "generation"),
            str_of(f, "dimension"),
            str_of(f, "cmd")
        );
        if int_of(f, "actual_exit") != -1 {
            println!(
                "  Exit: expected={} actual={}",
                int_of(f, "expect_exit"),
                int_of(f, "actual_exit")
            );
        }
        println!();
    }
    Ok(())
}

pub fn lineage(task_id: &str) -> Result<()> {
    let task = read_task(task_id)?;
    let checks = list_of(&task, "done_when");
    println!("PERMANENT LINEAGE (done_when entries)");
    println!("{RULE}");
    println!("Total: {} checks", checks.len());
    println!();
    for check in checks {
        let tag = check
            .get("finding_id")
            .and_then(Value::as_str)
            .unwrap_or("initial");
        let regression = if bool_of(check, "regression") {
            " [REGRESSION]"
        } else {
            ""
        };
        println!(
            "  [{tag}] {} gen={} dim={}{regression}",
            str_of(check, "severity"),
            int_of(check, "generation"),
            str_of(check, "dimension")
        );
        println!("    cmd: {}", str_of(check, "cmd"));
        println!("    expect_exit: {}", int_of(check, "expect_exit"));
        println!();
    }
    Ok(())
}

pub fn export_json(task_id: &str) -> Result<()> {
    let task = read_task(task_id)?;
    println!("{}", serde_json::to_string_pretty(&task)?);
    Ok(())
}

fn landscape_header() {
    println!(
        "{}{}{}{}Status",
        pad("Dimension", 25),
        pad("Tests", 8),
        pad("Survivors", 12),
        pad("Fitness", 10)
    );
    println!("{}", "─".repeat(67));
}

fn landscape_rows(task: &Value) {
    for dim in dimensions(task) {
        let data = &task["landscape"][dim.as_str()];
        let fit = fitness(int_of(data, "tests_run"), int_of(data, "survivors"));
        println!(
            "{}{}{}{}{}",
            pad(&dim, 25),
            pad(&int_of(data, "tests_run").to_string(), 8),
            pad(&int_of(data, "survivors").to_string(), 12),
            pad(&fit.to_string(), 10),
            dimension_status(fit, int_of(data, "zero_gens"))
        );
    }
}

pub fn landscape(task_id: &str) -> Result<()> {
    let task = read_task(task_id)?;
    println!();
    println!("THE RED QUEEN'S LANDSCAPE");
    println!("{RULE}");
    println!("Champion:    {}", str_of(&task, "champion"));
    println!("Generation:  {}", int_of(&task, "generation"));
    println!("Survivors:   {}", int_of(&task, "survivors_total"));
    println!("Lineage:     {} checks", list_of(&task, "done_when").len());
    println!("Beads Filed: {}", list_of(&task, "beads_filed").len());
    println!("Crown:       {}", crown_status(&task));
    println!();
    landscape_header();
    if dimensions(&task).is_empty() {
        println!("  (no dimensions tested yet)");
    } else {
        landscape_rows(&task);
    }
    println!();
    Ok(())
}

pub fn verdict(task_id: &str) -> Result<()> {
    let task = read_task(task_id)?;
    let all = list_of(&task, "findings");
    println!();
    println!("THE RED QUEEN'S VERDICT");
    println!("{RULE}");
    println!();
    println!("Champion:    {}", str_of(&task, "champion"));
    println!("Generations: {}", int_of(&task, "generation"));
    println!(
        "Lineage:     {} permanent checks",
        list_of(&task, "done_when").len()
    );
    println!(
        "Survivors:   {} — CRITICAL={} MAJOR={} MINOR={} OBS={}",
        int_of(&task, "survivors_total"),
        count_severity(all, "CRITICAL"),
        count_severity(all, "MAJOR"),
        count_severity(all, "MINOR"),
        count_severity(all, "OBSERVATION"),
    );
    println!("Beads Filed: {}", list_of(&task, "beads_filed").len());
    println!("Final:       {}", crown_status(&task));
    println!();
    println!("FITNESS LANDSCAPE");
    println!("{RULE}");
    landscape_header();
    landscape_rows(&task);
    println!();

    if !all.is_empty() {
        println!("FINDINGS");
        println!("{RULE}");
        for f in all {
            println!(
                "  [{}] {}: {}",
                str_of(f, "id"),
                str_of(f, "severity"),
                str_of(f, "title")
            );
        }
        println!();
    }
    if let Some(results) = task.get("validation_results").filter(|v| !v.is_null()) {
        println!("VALIDATION");
        println!("{RULE}");
        println!("All checks pass: {}", bool_of(results, "all_pass"));
        println!(
            "Passed: {}/{}",
            int_of(results, "passed"),
            int_of(results, "total")
        );
        let failed = list_of(results, "failed");
        if !failed.is_empty() {
            println!("Failed checks:");
            for f in failed {
                println!(
                    "  {} [{}]: {}",
                    str_of(f, "severity"),
                    str_of(f, "dimension"),
                    str_of(f, "cmd")
                );
            }
        }
        println!();
    }
    let beads = list_of(&task, "beads_filed");
    if !beads.is_empty() {
        println!("BEADS FILED");
        println!("{RULE}");
        for b in beads {
            println!(
                "  {}: {}",
                str_of(b, "finding_id"),
                str_of(b, "bead_output")
            );
        }
        println!();
    }
    println!("{RULE}");
    Ok(())
}

/// Deterministic next-generation allocation rules.
pub fn allocate(task_id: &str) -> Result<()> {
    let task = read_task(task_id)?;
    println!("ALLOCATION ADVICE (deterministic rules)");
    println!("{RULE}");
    println!();
    let dims = dimensions(&task);
    if dims.is_empty() {
        println!("No landscape data — start with broad exploration");
        return Ok(());
    }
    let generation = int_of(&task, "generation");
    let multiplier = escalation_multiplier(generation);
    println!(
        "  Escalation multiplier: {}x [gen {generation}]",
        flt(multiplier)
    );
    println!();
    for dim in dims {
        let data = &task["landscape"][dim.as_str()];
        let (tests_run, zero_gens) = (int_of(data, "tests_run"), int_of(data, "zero_gens"));
        let fit = fitness(tests_run, int_of(data, "survivors"));
        let leth = lethality(list_of(&task, "findings"), &dim);
        let reawaken = should_reawaken(zero_gens, generation);
        let base: i64 = if zero_gens >= 3 && !reawaken {
            0
        } else if reawaken {
            3
        } else if fit > 0.7 {
            6
        } else if fit > 0.5 {
            5
        } else if fit > 0.3 {
            4
        } else if fit > 0.1 {
            3
        } else if fit == 0.0 && tests_run > 0 {
            2
        } else {
            3
        };
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let alloc = if base == 0 {
            0
        } else {
            ((base as f64 * multiplier).round() as i64).max(2)
        };
        let label = if alloc == 0 {
            "SKIP (exhausted)".to_owned()
        } else {
            format!("{alloc} challengers")
        };
        let tag = if reawaken { " [REAWAKENED]" } else { "" };
        println!(
            "  {} fit={} leth={} {} -> {label}{tag}",
            pad(&dim, 20),
            pad(&fit.to_string(), 6),
            pad(&leth.to_string(), 6),
            pad(dimension_status(fit, zero_gens), 15),
        );
    }
    println!();
    Ok(())
}

/// How much damage has been inflicted across all dimensions.
pub fn carnage(task_id: &str) -> Result<()> {
    let task = read_task(task_id)?;
    let all = list_of(&task, "findings");
    let dims = dimensions(&task);
    println!();
    println!("THE RED QUEEN'S CARNAGE REPORT");
    println!("{RULE}");
    println!("Champion:    {}", str_of(&task, "champion"));
    println!("Generation:  {}", int_of(&task, "generation"));
    println!(
        "Escalation:  {}x",
        flt(escalation_multiplier(int_of(&task, "generation")))
    );
    println!();
    let total_tests: i64 = dims
        .iter()
        .map(|dim| int_of(&task["landscape"][dim.as_str()], "tests_run"))
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let kill_rate = if total_tests > 0 {
        round3(all.len() as f64 / total_tests as f64)
    } else {
        0.0
    };
    println!("Total Attacks:   {total_tests}");
    println!("Total Kills:     {}", all.len());
    println!(
        "Kill Rate:       {} [{}%]",
        flt(kill_rate),
        flt((kill_rate * 1000.0).round() / 10.0)
    );
    println!("  CRITICAL:      {}", count_severity(all, "CRITICAL"));
    println!("  MAJOR:         {}", count_severity(all, "MAJOR"));
    println!("  MINOR:         {}", count_severity(all, "MINOR"));
    println!("Beads Filed:     {}", list_of(&task, "beads_filed").len());
    println!();

    if !dims.is_empty() {
        println!(
            "{}{}{}{}Status",
            pad("Dimension", 20),
            pad("Attacks", 10),
            pad("Kills", 10),
            pad("Lethality", 12)
        );
        println!("{}", "─".repeat(67));
        for dim in &dims {
            let data = &task["landscape"][dim.as_str()];
            let fit = fitness(int_of(data, "tests_run"), int_of(data, "survivors"));
            println!(
                "{}{}{}{}{}",
                pad(dim, 20),
                pad(&int_of(data, "tests_run").to_string(), 10),
                pad(&int_of(data, "survivors").to_string(), 10),
                pad(&lethality(all, dim).to_string(), 12),
                dimension_status(fit, int_of(data, "zero_gens"))
            );
        }
    }
    println!();
    if kill_rate > 0.5 {
        println!("THREAT LEVEL: CRITICAL — codebase is hemorrhaging");
        println!("  The code cannot defend itself. Every other attack draws blood.");
    } else if kill_rate > 0.3 {
        println!("THREAT LEVEL: HIGH — significant vulnerabilities remain");
        println!("  The code is wounded. Sustained pressure will break it further.");
    } else if kill_rate > 0.1 {
        println!("THREAT LEVEL: MODERATE — defenses hold but gaps exist");
        println!("  Targeted attacks on weak dimensions can still find blood.");
    } else if total_tests > 0 {
        println!("THREAT LEVEL: LOW — codebase is defending well");
        println!("  But the Queen never stops. Dormant dimensions will reawaken.");
    } else {
        println!("THREAT LEVEL: UNKNOWN — no attacks launched yet");
    }
    println!();
    Ok(())
}

/// Run ALL done_when checks, reporting which generation each came from ("defeat ALL predecessors").
pub fn lineage_replay(task_id: &str) -> Result<()> {
    let task = read_task(task_id)?;
    let checks = list_of(&task, "done_when");
    if checks.is_empty() {
        println!("No lineage to replay");
        return Ok(());
    }
    println!();
    println!("LINEAGE REPLAY — Every predecessor must be defeated");
    println!("{RULE}");
    println!(
        "Total lineage: {} warriors from {} generations",
        checks.len(),
        int_of(&task, "generation")
    );
    println!();
    let mut per_generation: std::collections::BTreeMap<i64, (u32, u32)> =
        std::collections::BTreeMap::new();
    let (mut won, mut lost) = (0_u32, 0_u32);
    for check in checks {
        let result = shell(str_of(check, "cmd"));
        let expected = int_of(check, "expect_exit");
        let generation = int_of(check, "generation");
        let tally = per_generation.entry(generation).or_default();
        if result.exit == expected {
            won += 1;
            tally.0 += 1;
            println!(
                "  DEFEATED [gen {generation}] {}: {}",
                str_of(check, "dimension"),
                str_of(check, "cmd")
            );
        } else {
            lost += 1;
            tally.1 += 1;
            println!(
                "  SURVIVED [gen {generation}] {}: {} [expected={expected} got={}]",
                str_of(check, "dimension"),
                str_of(check, "cmd"),
                result.exit
            );
        }
    }
    println!();
    println!("PER-GENERATION SCORECARD");
    println!("{RULE}");
    for (generation, (passed, failed)) in &per_generation {
        let verdict = if *failed == 0 {
            "ALL DEFEATED".to_owned()
        } else {
            format!("{failed} SURVIVORS REMAIN")
        };
        println!(
            "  Gen {generation}: {passed}/{} defeated — {verdict}",
            passed + failed
        );
    }
    println!();
    println!("TOTAL: {won}/{} predecessors defeated", won + lost);
    if lost > 0 {
        println!("LINEAGE BROKEN: {lost} predecessors still standing — code must evolve further");
    } else {
        println!("LINEAGE INTACT: All predecessors defeated — the current code survives");
    }
    println!();
    Ok(())
}

/// Auto-promote severity for dimensions with consecutive survivors.
pub fn escalate(task_id: &str) -> Result<()> {
    let task = read_task(task_id)?;
    println!();
    println!("SEVERITY ESCALATION CHECK");
    println!("{RULE}");
    let dims = dimensions(&task);
    if dims.is_empty() {
        println!("No dimensions to check");
        return Ok(());
    }
    for dim in dims {
        let in_dimension: Vec<&Value> = list_of(&task, "findings")
            .iter()
            .filter(|f| str_of(f, "dimension") == dim)
            .collect();
        let consecutive = in_dimension.len().min(3);
        let current = in_dimension
            .last()
            .map_or("MINOR", |finding| str_of(finding, "severity"));
        let escalated = escalate_severity(current, consecutive);
        if escalated == current {
            println!("  {dim}: {current} (no escalation, {consecutive} recent)");
        } else {
            println!("  {dim}: {current} -> {escalated} ({consecutive} consecutive survivors)");
        }
    }
    println!();
    Ok(())
}
