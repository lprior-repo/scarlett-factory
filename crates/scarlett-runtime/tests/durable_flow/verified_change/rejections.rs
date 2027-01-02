use super::rig::{FIRST, REPAIRED, Review, Rig, SOURCE, Test, find, operator, review, trail, variant};
use super::verifier::{Mode, Verifier};
use scarlett_runtime::flow::owner;
use serde_json::{Value, json};
use sqlx::PgPool;

async fn run(pool: &PgPool, source: &str, mode: Mode, rounds: Vec<[Review; 2]>) -> Result<(Rig, String, Vec<Value>), Box<dyn std::error::Error>> {
    let mut rig = Rig::start(pool, source, Verifier::new(mode)?).await?;
    let status = rig.drive(operator(rounds)).await?;
    let outcomes = rig.outcomes().await?;
    Ok((rig, status, outcomes))
}

fn stopped(outcomes: &[Value], round: u64) -> Test {
    assert_eq!(find(outcomes, "report", round).map(|_| ()), None);
    assert_eq!(find(outcomes, "certify", round).map(|_| ()), None);
    let failure = find(outcomes, "report_failure", round).ok_or("report_failure")?;
    assert_eq!(failure["output"], json!({"verdict": "not certified", "round": round}));
    Ok(())
}

#[tokio::test]
async fn the_same_reviewer_cannot_satisfy_both_reviews() -> Test {
    let db = crate::fixture().await?;
    let (rig, status, outcomes) = run(&db.pool, SOURCE, Mode::Clean, vec![[review("alice", true), review("alice", true)]]).await?;
    assert_eq!(status, "failed");
    stopped(&outcomes, 0)?;
    assert_eq!(find(&outcomes, "repair", 0).map(|_| ()), None);
    assert_eq!(rig.steps_in("judge").await?, 1);
    rig.assert_replays().await
}

#[tokio::test]
async fn a_review_of_another_tree_is_stale_and_stops_the_run() -> Test {
    let db = crate::fixture().await?;
    let mut other = review("bob", true);
    other.tree = Some(REPAIRED.digest.to_owned());
    let (rig, status, outcomes) = run(&db.pool, SOURCE, Mode::Clean, vec![[review("alice", true), other]]).await?;
    assert_eq!(status, "failed");
    stopped(&outcomes, 0)?;
    assert_eq!(find(&outcomes, "reviews", 0).ok_or("reviews")?["output"]["tree"], FIRST.digest);
    rig.assert_replays().await
}

#[tokio::test]
async fn a_changed_tree_invalidates_the_review_given_before_the_repair() -> Test {
    let db = crate::fixture().await?;
    let mut stale = review("bob", true);
    stale.tree = Some(FIRST.digest.to_owned());
    let rounds = vec![[review("alice", true), review("bob", false)], [review("alice", true), stale]];
    let (rig, status, outcomes) = run(&db.pool, SOURCE, Mode::Clean, rounds).await?;
    assert_eq!(status, "failed");
    stopped(&outcomes, 1)?;
    let second = find(&outcomes, "reviews", 1).ok_or("reviews@1")?;
    assert_eq!(second["output"]["tree"], REPAIRED.digest);
    assert_eq!(second["output"]["b"]["tree"], FIRST.digest);
    assert_eq!(find(&outcomes, "verify", 1).ok_or("verify@1")?["output"]["commit"], REPAIRED.commit);
    rig.assert_replays().await
}

#[tokio::test]
async fn a_second_rejection_gets_no_second_repair() -> Test {
    let db = crate::fixture().await?;
    let rounds = vec![[review("alice", false), review("bob", true)], [review("alice", true), review("bob", false)]];
    let (rig, status, outcomes) = run(&db.pool, SOURCE, Mode::Clean, rounds).await?;
    assert_eq!(status, "failed");
    stopped(&outcomes, 1)?;
    assert_eq!(outcomes.iter().filter(|o| o["node"] == "repair").count(), 1);
    assert_eq!(rig.steps_in("publish").await?, 0);
    rig.assert_replays().await
}

#[tokio::test]
async fn a_receipt_for_another_tree_is_stale_and_no_review_is_requested() -> Test {
    let db = crate::fixture().await?;
    let (rig, status, outcomes) = run(&db.pool, SOURCE, Mode::Stale, vec![]).await?;
    assert_eq!(status, "failed");
    stopped(&outcomes, 0)?;
    assert_eq!(trail(&outcomes).last().map(String::as_str), Some("report_failure@0"));
    assert!(trail(&outcomes).iter().all(|n| !n.starts_with("gates") && !n.starts_with("review")));
    assert!(rig.asked.iter().all(|(node, _)| node == "spec_review"));
    rig.assert_replays().await
}

#[tokio::test]
async fn reordered_lanes_and_a_missing_receipt_are_rejected_by_the_worker() -> Test {
    let db = crate::fixture().await?;
    for mode in [Mode::Reordered, Mode::NoReceipt] {
        let (rig, status, outcomes) = run(&db.pool, SOURCE, mode, vec![]).await?;
        assert_eq!(status, "failed");
        let verify = find(&outcomes, "verify", 0).ok_or("verify")?;
        assert_eq!((verify["status"].as_str(), verify["class"].as_str()), (Some("failure"), Some("judge_report")));
        stopped(&outcomes, 0)?;
        assert!(rig.asked.iter().all(|(node, _)| node == "spec_review"));
        rig.assert_replays().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_tree_the_verifier_rejects_never_reaches_review() -> Test {
    let db = crate::fixture().await?;
    let source = variant("        git add calc.sh\n        git commit -q -m \"implement", "        echo '# FORBIDDEN' >> calc.sh\n        git add calc.sh\n        git commit -q -m \"implement");
    let (rig, status, outcomes) = run(&db.pool, &source, Mode::Clean, vec![]).await?;
    assert_eq!(status, "failed");
    let verify = find(&outcomes, "verify", 0).ok_or("verify")?;
    assert_eq!((verify["status"].as_str(), verify["class"].as_str()), (Some("failure"), Some("judge")));
    assert_eq!(verify["output"]["variant"], "Reject");
    assert_eq!(verify["output"]["code_findings"], 0);
    assert_eq!(verify["output"]["gate_failures"], 1);
    stopped(&outcomes, 0)?;
    assert!(rig.asked.iter().all(|(node, _)| node == "spec_review"));
    rig.assert_replays().await
}

#[tokio::test]
async fn failing_checks_stop_before_the_verifier_runs() -> Test {
    let db = crate::fixture().await?;
    let source = variant("echo $(($2 + $3))' > calc.sh\n        git add", "echo $(($2 - $3))' > calc.sh\n        git add");
    let (rig, status, outcomes) = run(&db.pool, &source, Mode::Clean, vec![]).await?;
    assert_eq!(status, "failed");
    let checks = find(&outcomes, "checks", 0).ok_or("checks")?;
    assert_eq!((checks["status"].as_str(), checks["output"]["code"].as_i64()), (Some("failure"), Some(1)));
    stopped(&outcomes, 0)?;
    assert_eq!(rig.steps_in("judge").await?, 0);
    rig.assert_replays().await
}

#[tokio::test]
async fn a_missing_review_leaves_the_run_uncertified_and_waiting() -> Test {
    let db = crate::fixture().await?;
    let mut rig = Rig::start(&db.pool, SOURCE, Verifier::new(Mode::Clean)?).await?;
    let mut answer = operator(vec![[review("alice", true), review("bob", true)]]);
    let status = rig.turns(120, |node, config| if node == "review_b" { None } else { answer(node, config) }).await?;
    assert_eq!(status, "running");
    let outcomes = rig.outcomes().await?;
    assert_eq!(trail(&outcomes).last().map(String::as_str), Some("review_a@0"));
    assert_eq!(rig.steps_in("judge").await?, 1);
    Ok(())
}

#[tokio::test]
async fn moving_the_tree_after_review_fails_certification() -> Test {
    let db = crate::fixture().await?;
    let source = variant("        to: certify\n", "        to: tamper\n").replacen(
        "  certify:\n",
        "  tamper:\n    step: process\n    config:\n      env: {GIT_AUTHOR_NAME: x, GIT_AUTHOR_EMAIL: x@example.invalid, GIT_COMMITTER_NAME: x, GIT_COMMITTER_EMAIL: x@example.invalid}\n      command: \"echo more >> calc.sh && git commit -qam moved\"\n    next: certify\n  certify:\n",
        1,
    );
    let (rig, status, outcomes) = run(&db.pool, &source, Mode::Clean, vec![[review("alice", true), review("bob", true)]]).await?;
    assert_eq!(status, "failed");
    assert_eq!(find(&outcomes, "tamper", 0).ok_or("tamper")?["status"], "success");
    let certify = find(&outcomes, "certify", 0).ok_or("certify")?;
    assert_eq!((certify["status"].as_str(), certify["class"].as_str()), (Some("failure"), Some("commit")));
    assert_eq!(find(&outcomes, "report", 0).map(|_| ()), None);
    assert_eq!(rig.steps_in("publish").await?, 0);
    rig.assert_replays().await
}

#[tokio::test]
async fn dirty_reviewed_tree_cannot_be_certified_even_at_the_original_commit() -> Test {
    let db = crate::fixture().await?;
    let source = variant("        to: certify\n", "        to: tamper\n").replacen(
        "  certify:\n",
        "  tamper:\n    step: process\n    config: {command: 'printf dirty > calc.sh'}\n    next: certify\n  certify:\n",
        1,
    );
    let (rig, status, outcomes) = run(&db.pool, &source, Mode::Clean, vec![[review("alice", true), review("bob", true)]]).await?;
    assert_eq!(status, "failed");
    assert_eq!(find(&outcomes, "verify", 0).ok_or("verify")?["output"]["commit"], FIRST.commit);
    assert_eq!(find(&outcomes, "tamper", 0).ok_or("tamper")?["status"], "success");
    let certify = find(&outcomes, "certify", 0).ok_or("certify")?;
    assert_eq!(certify["class"], "dirty_tree");
    assert!(find(&outcomes, "report", 0).is_none());
    assert_eq!(rig.steps_in("publish").await?, 0);
    rig.assert_replays().await
}

#[tokio::test]
async fn the_workflow_cannot_choose_the_verifier_policy() -> Test {
    let db = crate::fixture().await?;
    owner::install(&db.pool).await?;
    for extra in ["base: 0123456789abcdef0123456789abcdef01234567", "policy: lenient", "approve: any"] {
        let source = variant("step: judge\n    config: {commit:", &format!("step: judge\n    config: {{{extra}, commit:"));
        let project = format!("policy-{}", extra.len());
        let started = owner::start_yaml(&db.pool, &project, "change", &source, json!({"params": {"base": FIRST.commit}})).await;
        assert!(started.is_err(), "{extra} was admitted");
        let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1").bind(&project).fetch_one(&db.pool).await?;
        assert_eq!(runs, 0);
    }
    Ok(())
}
