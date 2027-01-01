use super::{driver, owner, projects};
use serde_json::{Value, json};
use uuid::Uuid;

const SOURCE: &str = include_str!("../../../../scarlett-flow/examples/branching.yaml");

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn high_choice_persists_only_first_matching_branch() -> Result<(), sqlx::Error> {
    run_choice(25, "high_tier", "finish_high", 3).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn middle_choice_persists_only_middle_branch() -> Result<(), sqlx::Error> {
    run_choice(15, "mid_tier", "finish_mid", 2).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn fallback_choice_persists_only_fallback_branch() -> Result<(), sqlx::Error> {
    run_choice(5, "fallback_tier", "done", 1).await
}

async fn run_choice(
    score: i64,
    winner: &str,
    finish: &str,
    result: i64,
) -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-choice-{}", Uuid::new_v4());
    let source = SOURCE.replacen("10 + 5", &score.to_string(), 1);
    assert_ne!(source, SOURCE);
    let run = owner::start_yaml(pool, &project, "choice", &source, json!({})).await?;
    let (mut owner, _) = driver(pool, run, "structured-choice-owner").await?;
    for _ in 0..32 {
        owner.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("success") {
            break;
        }
    }
    drop(owner);
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["result"], result);
    assert!(report.get("history_error").is_none());
    assert_eq!(report["errors"], json!([]));
    assert_eq!(report["active"], json!([]));
    assert!(
        report["timeline"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );
    check_outcomes(&report, score, winner, finish, result)?;
    let completed: Vec<String> =
        sqlx::query_scalar("SELECT state FROM flow.step WHERE run_id = $1 ORDER BY firing")
            .bind(run)
            .fetch_all(pool)
            .await?;
    assert_eq!(completed, ["done", "done", "done", "done", "done"]);
    Ok(())
}

fn check_outcomes(
    report: &Value,
    score: i64,
    winner: &str,
    finish: &str,
    result: i64,
) -> Result<(), sqlx::Error> {
    let outcomes = report
        .get("outcomes")
        .and_then(Value::as_array)
        .ok_or(sqlx::Error::RowNotFound)?;
    let mut names = outcomes
        .iter()
        .map(|item| {
            item.get("node")
                .and_then(Value::as_str)
                .ok_or(sqlx::Error::RowNotFound)
        })
        .collect::<Result<Vec<_>, _>>()?;
    names.sort_unstable();
    let mut required = [
        "compute_score",
        "route_decision",
        winner,
        finish,
        "__choice_result",
    ];
    required.sort_unstable();
    assert_eq!(names, required);
    for outcome in outcomes {
        assert_eq!(outcome["status"], "success");
    }
    for (name, value) in [
        ("compute_score", score),
        (winner, result),
        (finish, result),
        ("__choice_result", result),
    ] {
        let outcome = outcomes
            .iter()
            .find(|item| item.get("node").and_then(Value::as_str) == Some(name))
            .ok_or(sqlx::Error::RowNotFound)?;
        assert_eq!(outcome["output"], value, "{name}");
    }
    Ok(())
}
