#![cfg(feature = "flow-engine")]

use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

type Test = Result<(), Box<dyn std::error::Error>>;

async fn run(
    pool: &PgPool,
    project: &str,
    source: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, project, "routing", source, json!({})).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        Uuid::new_v4().to_string(),
        "routing-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    for _ in 0..16 {
        driver.tick().await?;
        let report = owner::inspect(pool, project, run).await?;
        if report["active"].as_array().is_some_and(Vec::is_empty) {
            return Ok(report);
        }
    }
    Err("routing run did not settle".into())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn no_eligible_arm_skips_normally() -> Test {
    let db = super::fixture().await?;
    let source = r#"nodes:
  choose:
    step: noop
    select:
      - {to: left, when: "${{ false }}"}
      - {to: right, when: "${{ false }}"}
  left: {step: noop}
  right: {step: noop}
"#;
    let report = run(&db.pool, "owner-routing-skip", source).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["errors"], json!([]));
    assert!(report["outcomes"].as_array().is_some_and(|outcomes| {
        outcomes
            .iter()
            .all(|outcome| outcome["node"] != "left" && outcome["node"] != "right")
    }));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn no_eligible_arm_with_error_fallthrough_fails() -> Test {
    let db = super::fixture().await?;
    let source = r#"nodes:
  choose:
    step: noop
    select:
      fallthrough: error
      arms:
        - {to: left, when: "${{ false }}"}
        - {to: right, when: "${{ false }}"}
  left: {step: noop}
  right: {step: noop}
"#;
    let report = run(&db.pool, "owner-routing-error", source).await?;
    assert_eq!(report["status"], "failed", "{report}");
    assert!(
        report["errors"]
            .as_array()
            .is_some_and(|errors| !errors.is_empty())
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn weighted_random_route_is_accepted_and_recovered_by_inspect() -> Test {
    let db = super::fixture().await?;
    let source = r#"nodes:
  choose:
    step: noop
    select:
      policy: tiers
      tiers:
        - rule: weighted_random
          arms:
            - {to: left, weight: 3, when: "${{ true }}"}
            - {to: right, weight: 1}
  left: {step: noop}
  right: {step: noop}
"#;
    let report = run(&db.pool, "owner-routing-weighted", source).await?;
    assert_eq!(report["status"], "success", "{report}");
    let outcomes = report["outcomes"].as_array().ok_or("missing outcomes")?;
    assert!(
        outcomes
            .iter()
            .any(|outcome| outcome["node"] == "left" || outcome["node"] == "right")
    );
    assert_eq!(report["errors"], json!([]));
    Ok(())
}
