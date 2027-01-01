use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::types::StepKey,
};
use serde_json::json;

const PROJECT: &str = "api-errors";
const MODEL: &str = "nodes: {work: {step: model, config: {prompt: go}}}\n";
type Test = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn recheck_with_longest_request_id_is_a_typed_error() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", MODEL, json!({})).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let policy = StandardPolicy {
        model_cost: 1,
        ..StandardPolicy::default()
    };
    let mut driver = Owner::new(pool.to_owned(), "o".into(), "m".into(), policy);
    assert!(driver.claim(shard).await?);
    driver.tick().await?;
    let key = StepKey {
        run_id: run,
        execution: 0,
        firing: 1,
        attempt: 1,
    };
    let sent = owner::recheck(pool, PROJECT, key, &"r".repeat(256)).await;
    assert!(sent.is_err());
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE dedupe_key LIKE 'external:recheck:%'")
        .fetch_one(pool)
        .await?;
    assert_eq!(rows, 0);
    Ok(())
}

#[tokio::test]
async fn install_on_a_closed_pool_returns_the_database_error() -> Test {
    let db = super::fixture().await?;
    db.pool.close().await;
    assert!(owner::install(&db.pool).await.is_err());
    Ok(())
}
