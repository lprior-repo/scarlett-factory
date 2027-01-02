use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{projects, types::StepKey};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const GATE: &str = r#"name: human-gate
finish: done
nodes:
  draft: {step: noop, config: "${{ 'draft-1' }}", next: approve}
  approve:
    step: ask
    config: {question: "Approve the draft?"}
    select:
      - when: ${{ output == 'approve' }}
        to: ship
      - to: revise
  ship: {step: noop, config: "${{ 'shipped' }}", next: done}
  revise: {step: noop, config: "${{ 'revised' }}", next: done}
  done: {step: noop, join: any}
"#;

const REVISE_LOOP: &str = r#"name: revise-loop
finish: done
nodes:
  draft: {step: noop, join: any, budget: {max_firings: 4}, config: "${{ 'draft-' + generation }}", next: approve}
  approve:
    step: ask
    config: {question: "Approve?"}
    budget: {max_firings: 4}
    select:
      - when: ${{ output == 'approve' }}
        to: done
      - to: draft
        back: true
  done: {step: noop}
"#;

async fn driver(
    pool: &PgPool,
    run: Uuid,
    name: &str,
) -> Result<(Owner<StandardPolicy>, i16), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        name.to_owned(),
        format!("{name}-machine"),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

async fn open_gate(pool: &PgPool, run: Uuid) -> Result<Option<StepKey>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT execution, firing, attempt FROM flow.step WHERE run_id = $1 AND queue = 'wait' AND state = 'queued' ORDER BY firing LIMIT 1",
    )
    .bind(run)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(StepKey {
            run_id: run,
            execution: row.try_get("execution")?,
            firing: row.try_get("firing")?,
            attempt: row.try_get("attempt")?,
        })
    })
    .transpose()
}

async fn tick_until_gate(
    owner: &mut Owner<StandardPolicy>,
    pool: &PgPool,
    run: Uuid,
) -> Result<StepKey, sqlx::Error> {
    for _ in 0..16 {
        owner.tick().await?;
        if let Some(key) = open_gate(pool, run).await? {
            return Ok(key);
        }
    }
    Err(sqlx::Error::RowNotFound)
}

async fn tick_until_success(
    owner: &mut Owner<StandardPolicy>,
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<(), sqlx::Error> {
    for _ in 0..32 {
        owner.tick().await?;
        if projects::status(pool, project, run).await?.as_deref() == Some("success") {
            return Ok(());
        }
    }
    Err(sqlx::Error::RowNotFound)
}

fn node_output<'a>(report: &'a Value, name: &str) -> Option<&'a Value> {
    report["outcomes"]
        .as_array()?
        .iter()
        .filter(|item| item["node"] == name)
        .max_by_key(|item| item["generation"].as_u64())
        .map(|item| &item["output"])
}

#[tokio::test]
async fn approval_after_owner_takeover_selects_ship_and_never_revise() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("run-api-gate-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "gate", GATE, json!({})).await?;
    let (mut first, shard) = driver(pool, run, "run-api-gate-a").await?;
    let key = tick_until_gate(&mut first, pool, run).await?;
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("running")
    );
    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run, "run-api-gate-b").await?;
    assert!(owner::answer(pool, &project, key, json!("approve")).await?);
    tick_until_success(&mut second, pool, &project, run).await?;
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(node_output(&report, "ship"), Some(&json!("shipped")));
    assert_eq!(node_output(&report, "revise"), None);
    assert_eq!(node_output(&report, "draft"), Some(&json!("draft-1")));
    assert_eq!(report["errors"], json!([]));
    Ok(())
}

#[tokio::test]
async fn any_other_answer_takes_the_revise_branch() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("run-api-gate-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "gate", GATE, json!({})).await?;
    let (mut owner, _) = driver(pool, run, "run-api-gate-revise").await?;
    let key = tick_until_gate(&mut owner, pool, run).await?;
    assert!(owner::answer(pool, &project, key, json!("revise")).await?);
    tick_until_success(&mut owner, pool, &project, run).await?;
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(node_output(&report, "revise"), Some(&json!("revised")));
    assert_eq!(node_output(&report, "ship"), None);
    Ok(())
}

#[tokio::test]
async fn revise_loop_asks_again_and_finishes_only_on_approval() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("run-api-loop-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "loop", REVISE_LOOP, json!({})).await?;
    let (mut owner, _) = driver(pool, run, "run-api-loop-owner").await?;
    for answer in ["revise", "revise"] {
        let key = tick_until_gate(&mut owner, pool, run).await?;
        assert!(owner::answer(pool, &project, key, json!(answer)).await?);
        assert_eq!(
            projects::status(pool, &project, run).await?.as_deref(),
            Some("running")
        );
    }
    let key = tick_until_gate(&mut owner, pool, run).await?;
    assert!(owner::answer(pool, &project, key, json!("approve")).await?);
    tick_until_success(&mut owner, pool, &project, run).await?;
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(node_output(&report, "draft"), Some(&json!("draft-2")));
    assert_eq!(node_output(&report, "approve"), Some(&json!("approve")));
    let states: Vec<String> =
        sqlx::query_scalar("SELECT state FROM flow.step WHERE run_id = $1 ORDER BY firing")
            .bind(run)
            .fetch_all(pool)
            .await?;
    assert_eq!(states, ["done"; 7]);
    Ok(())
}
