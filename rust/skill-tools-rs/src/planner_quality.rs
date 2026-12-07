//! `review-task` and `quality-gate`: print the three reviews of a planner task.

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use crate::planner::{load_session, obj, text, validate_session_id};
use crate::planner_review::{adversarial_review, overall, review_contracts, review_test_design};

struct BoxText {
    title: &'static str,
    score_pad: &'static str,
    findings_heading: &'static str,
    advice_heading: &'static str,
    finding_bullet: &'static str,
    advice_bullet: &'static str,
}

fn print_review_box(text: &BoxText, review: &crate::planner_review::Review) {
    println!("┌─ {}", text.title);
    println!(
        "│ Score: {}/100 (Grade: {}){}│",
        review.score,
        review.grade(),
        text.score_pad
    );
    if !review.findings.is_empty() {
        println!("│                                            │");
        println!("{}", text.findings_heading);
        for finding in &review.findings {
            println!("│   {} {finding}", text.finding_bullet);
        }
    }
    if !review.advice.is_empty() {
        println!("│                                            │");
        println!("{}", text.advice_heading);
        for advice in &review.advice {
            println!("│   {} {advice}", text.advice_bullet);
        }
    }
    println!("└────────────────────────────────────────────┘");
    println!();
}

pub fn review_task(session_id: &str, task_id: &str) -> Result<()> {
    validate_session_id(session_id)?;
    let session = load_session(session_id)?;
    let task = obj(&session, "tasks")?
        .get(task_id)
        .ok_or_else(|| anyhow!("Task '{task_id}' not found in session"))?;
    let data = task.get("data").unwrap_or(&Value::Null);

    println!("╔════════════════════════════════════════════╗");
    println!("║     🔍 TASK QUALITY REVIEW                ║");
    println!("╚════════════════════════════════════════════╝");
    println!();
    println!("Task: {task_id} - {}", text(task.get("title")));
    println!();

    let issues = "│ Issues:                                    │";
    let recommendations = "│ Recommendations:                           │";
    let contract = review_contracts(data);
    print_review_box(
        &BoxText {
            title: "Contract Review (Design by Contract) ────┐",
            score_pad: "           ",
            findings_heading: issues,
            advice_heading: recommendations,
            finding_bullet: "•",
            advice_bullet: "→",
        },
        &contract,
    );
    let tests = review_test_design(data);
    print_review_box(
        &BoxText {
            title: "Test Design Review (Martin Fowler) ──────┐",
            score_pad: "            ",
            findings_heading: issues,
            advice_heading: recommendations,
            finding_bullet: "•",
            advice_bullet: "→",
        },
        &tests,
    );
    let adversarial = adversarial_review(data);
    print_review_box(
        &BoxText {
            title: "Adversarial Review (Red Queen) ───────────┐",
            score_pad: "            ",
            findings_heading: "│ Attacks (What's Wrong):                    │",
            advice_heading: "│ Improvements:                              │",
            finding_bullet: "⚔️ ",
            advice_bullet: "💡",
        },
        &adversarial,
    );

    let average = overall([contract.score, tests.score, adversarial.score]);
    println!("OVERALL QUALITY SCORE: {average}/100");
    if average >= 80 {
        println!("✅ Task meets quality standards - ready to generate bead");
    } else if average >= 60 {
        println!("⚠️  Task needs improvement - address recommendations before generating bead");
    } else {
        println!("❌ Task FAILS quality gate - must fix issues before proceeding");
    }
    println!();
    println!(
        "Review complete. Use 'skill-tools planner generate-bead {session_id} {task_id}' when ready."
    );
    Ok(())
}

pub fn quality_gate(session_id: &str) -> Result<()> {
    validate_session_id(session_id)?;
    let session = load_session(session_id)?;
    println!("╔════════════════════════════════════════════╗");
    println!("║   🚦 COMPREHENSIVE QUALITY GATE            ║");
    println!("╚════════════════════════════════════════════╝");
    println!();
    let (mut passed, mut warned, mut failed) = (0, 0, 0);
    for (task_id, task) in obj(&session, "tasks")? {
        let data = task.get("data").unwrap_or(&Value::Null);
        let average = overall([
            review_contracts(data).score,
            review_test_design(data).score,
            adversarial_review(data).score,
        ]);
        let title = text(task.get("title"));
        if average >= 80 {
            println!("✅ {task_id}: {title} - PASS {average}/100");
            passed += 1;
        } else if average >= 60 {
            println!("⚠️  {task_id}: {title} - WARN {average}/100");
            warned += 1;
        } else {
            println!("❌ {task_id}: {title} - FAIL {average}/100");
            failed += 1;
        }
    }
    println!();
    println!("Results: {passed} passed, {warned} warnings, {failed} failures");
    println!();
    if failed > 0 {
        println!("❌ Quality gate FAILED - fix failing tasks before proceeding");
        bail!("{failed} tasks failed quality review");
    } else if warned > 0 {
        println!("⚠️  Quality gate PASSED with warnings - review recommendations");
    } else {
        println!("✅ All tasks passed quality gate - ready to generate beads");
    }
    Ok(())
}
