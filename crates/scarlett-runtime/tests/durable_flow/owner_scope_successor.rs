use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::{codec, projects},
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "owner-scope-successor";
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

async fn fail_acquiring(pool: &PgPool, run: Uuid, shard: i16) -> Result<(), sqlx::Error> {
    let rows: Vec<(i32, i32)> = sqlx::query_as(
        "SELECT scope, instance FROM flow.scope WHERE run_id = $1 AND state = 'acquiring'",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    for (scope, instance) in rows {
        let body = format!(
            r#"{{"state":"failed","scope":{scope},"execution":0,"instance":{instance},"machine":"scope-successor-machine","sandbox_ref":null}}"#
        );
        sqlx::query(
            "UPDATE flow.scope SET state = 'failed' WHERE run_id = $1 AND scope = $2 AND instance = $3",
        )
        .bind(run)
        .bind(scope)
        .bind(instance)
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
    }
    Ok(())
}

#[tokio::test]
async fn successor_in_a_failed_scope_fails_when_its_fresh_acquisition_fails() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-{}", Uuid::new_v4());
    let input = json!({"params": {"items": ["a", "b"]}});
    let run = owner::start_yaml(pool, &project, "scopes", SOURCE, input).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "scope-successor-owner".into(),
        "scope-successor-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    let mut rounds = 0usize;
    while projects::status(pool, &project, run).await?.as_deref() == Some("running") {
        rounds += 1;
        assert!(rounds <= 12, "{}", owner::inspect(pool, &project, run).await?);
        driver.tick().await?;
        fail_acquiring(pool, run, shard).await?;
    }
    let report = owner::inspect(pool, &project, run).await?;
    let failed = report["outcomes"].as_array().map_or(0, |outcomes| {
        outcomes
            .iter()
            .filter(|outcome| outcome.to_string().contains("scope_failed"))
            .count()
    });
    assert_eq!(failed, 3, "{report}");
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("failed"),
        "{report}"
    );
    Ok(())
}
