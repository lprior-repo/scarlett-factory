use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::codec,
};
use serde_json::json;
use uuid::Uuid;

const PROJECT: &str = "owner-scope-failure";
const SOURCE: &str = r#"entry: each
finish: joined
nodes:
  each:
    run: 'exit 0'
    for_each: {items: "${{ params.items }}", parallel: true, max_parallel: 2, until: joined}
    next: joined
  joined:
    step: noop
"#;

type Test = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn failed_workspace_finishes_every_sibling_step_in_its_scope() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "scopes", SOURCE, json!({"params": {"items": ["a", "b"]}})).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "scope-failure-owner".into(),
        "scope-failure-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    driver.tick().await?;
    let dump = owner::inspect(pool, &project, run).await?;
    let (scope, instance): (i32, i32) = sqlx::query_as(
        "SELECT scope, instance FROM flow.scope WHERE run_id = $1 AND state = 'acquiring'",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error}: {dump}"))?;
    let body = format!(
        r#"{{"state":"failed","scope":{scope},"execution":0,"instance":{instance},"machine":"scope-failure-machine","sandbox_ref":null}}"#
    );
    sqlx::query("UPDATE flow.scope SET state = 'failed' WHERE run_id = $1 AND scope = $2")
        .bind(run)
        .bind(scope)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.inbox (run_id, shard, dedupe_key, body) VALUES ($1, $2, $3, $4)",
    )
    .bind(run)
    .bind(shard)
    .bind(format!("scope:0:{scope}:{instance}"))
    .bind(codec::pack(&body)?)
    .execute(pool)
    .await?;
    for _ in 0..6 {
        driver.tick().await?;
    }
    let report = owner::inspect(pool, &project, run).await?;
    let failed = report["outcomes"]
        .as_array()
        .map_or(0, |outcomes| {
            outcomes
                .iter()
                .filter(|outcome| outcome.to_string().contains("scope_failed"))
                .count()
        });
    assert_eq!(failed, 2, "{report}");
    Ok(())
}
