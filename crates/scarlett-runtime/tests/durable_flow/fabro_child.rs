use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{projects, types::StepKey};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const REVIEW_PARENT: &str = r#"name: parent-review
finish: report
nodes:
  plan: {step: noop, config: "${{ 'plan' }}", next: review}
  review:
    step: workflow
    config:
      context:
        params: {topic: "${{ params.topic }}"}
      workflow: |
        finish: verdict
        nodes:
          verdict: {step: noop, config: "${{ 'reviewed-' + params.topic }}"}
    select:
      - when: ${{ status == 'success' }}
        to: report
      - to: recover
  recover: {step: noop, config: "${{ 'recovered' }}", next: report}
  report: {step: noop, join: any, config: "${{ input }}"}
"#;

const FAILING_CHILD: &str = r#"name: parent-recover
finish: report
nodes:
  review:
    step: workflow
    config:
      workflow: |
        nodes:
          gate:
            step: noop
            fallthrough: error
            select:
              - when: ${{ false }}
                to: never
          never: {step: noop}
    select:
      - when: ${{ status == 'success' }}
        to: report
      - to: recover
  recover: {step: noop, config: "${{ 'recovered' }}", next: report}
  report: {step: noop, join: any, config: "${{ input }}"}
"#;

const GATED_CHILD: &str = r#"name: parent-gate
finish: report
nodes:
  review:
    step: workflow
    config:
      workflow: |
        finish: result
        nodes:
          approve:
            step: ask
            config: {question: "Ship it?"}
            select:
              - when: ${{ output == 'approve' }}
                to: ship
              - to: hold
          ship: {step: noop, config: "${{ 'shipped' }}", next: result}
          hold: {step: noop, config: "${{ 'held' }}", next: result}
          result: {step: noop, join: any, config: "${{ input }}"}
    next: report
  report: {step: noop, config: "${{ input }}"}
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

async fn settle(
    owner: &mut Owner<StandardPolicy>,
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<(), sqlx::Error> {
    for _ in 0..48 {
        owner.tick().await?;
        if projects::status(pool, project, run).await?.as_deref() != Some("running") {
            return Ok(());
        }
    }
    Err(sqlx::Error::RowNotFound)
}

async fn children(pool: &PgPool, run: Uuid) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    sqlx::query_as("SELECT run_id, status FROM flow.run WHERE parent_run = $1 ORDER BY run_id")
        .bind(run)
        .fetch_all(pool)
        .await
}

fn latest_output<'a>(report: &'a Value, name: &str) -> Option<&'a Value> {
    report["outcomes"]
        .as_array()?
        .iter()
        .filter(|item| item["node"] == name)
        .max_by_key(|item| item["generation"].as_u64())
        .map(|item| &item["output"])
}

#[tokio::test]
async fn child_result_feeds_the_parent_and_runs_exactly_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("fabro-child-{}", Uuid::new_v4());
    let input = json!({"params": {"topic": "release"}});
    let run = owner::start_yaml(pool, &project, "review", REVIEW_PARENT, input).await?;
    let (mut owner, _) = driver(pool, run, "fabro-child-owner").await?;
    settle(&mut owner, pool, &project, run).await?;
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(latest_output(&report, "recover"), None);
    assert_eq!(report["result"]["result"], "reviewed-release");
    assert_eq!(report["result"]["status"], "success");
    assert_eq!(latest_output(&report, "review"), Some(&report["result"]));
    let kids = children(pool, run).await?;
    assert_eq!(kids.len(), 1);
    assert_eq!(kids[0].1, "success");
    Ok(())
}

#[tokio::test]
async fn failed_child_is_routed_by_the_parent_failure_edge() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("fabro-child-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "failing", FAILING_CHILD, json!({})).await?;
    let (mut owner, _) = driver(pool, run, "fabro-child-fail").await?;
    settle(&mut owner, pool, &project, run).await?;
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(latest_output(&report, "recover"), Some(&json!("recovered")));
    let kids = children(pool, run).await?;
    assert_eq!(
        kids.iter().map(|kid| kid.1.as_str()).collect::<Vec<_>>(),
        ["failed"]
    );
    Ok(())
}

#[tokio::test]
async fn child_gate_answer_after_parent_takeover_completes_the_parent() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("fabro-child-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "gated", GATED_CHILD, json!({})).await?;
    let (mut first, shard) = driver(pool, run, "fabro-child-a").await?;
    for _ in 0..6 {
        first.tick().await?;
    }
    let kids = children(pool, run).await?;
    assert_eq!(kids.len(), 1);
    let child = kids[0].0;
    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run, "fabro-child-b").await?;
    let key = StepKey {
        run_id: child,
        execution: 0,
        firing: 1,
        attempt: 1,
    };
    assert!(owner::answer(pool, &project, key, json!("approve")).await?);
    settle(&mut second, pool, &project, run).await?;
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(children(pool, run).await?, [(child, "success".to_owned())]);
    let child_report = owner::inspect(pool, &project, child).await?;
    assert_eq!(
        latest_output(&child_report, "ship"),
        Some(&json!("shipped"))
    );
    assert_eq!(latest_output(&child_report, "hold"), None);
    Ok(())
}
