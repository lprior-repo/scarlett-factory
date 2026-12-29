use scarlett_runtime::flow::store::{
    runs, turn,
    types::{Record, Save},
};
use sqlx::PgPool;
use uuid::Uuid;

async fn run(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(
        pool,
        "residual-timer",
        key,
        r#"{"nodes":[]}"#,
        1,
        "{}",
        None,
    )
    .await
}
fn record(body: &str) -> Record {
    Record {
        origin: "engine".into(),
        body: body.into(),
    }
}
async fn kinds(pool: &PgPool, id: Uuid) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT kind FROM flow.timer WHERE run_id=$1 ORDER BY kind")
        .bind(id)
        .fetch_all(pool)
        .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn residual_timer_claim_expiry_regressions() -> Result<(), sqlx::Error> {
    for (key, repeat, claim_no, expected) in [
        ("never", "never", 1_i64, "uncertain"),
        ("fifth", "safe", 5, "worker_lost"),
    ] {
        let db = super::fixture().await?;
        let pool = &db.pool;
        let id = run(pool, key).await?;
        let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
            .bind(id)
            .fetch_one(pool)
            .await?;
        sqlx::query("INSERT INTO flow.step(run_id,execution,firing,attempt,shard,queue,machine,repeat,body,state,claim_no,claimed_by,claim_until) VALUES($1,0,9,0,$2,$3,'m',$4,$5,'running',$6,'old',clock_timestamp()-interval '1 second')").bind(id).bind(shard).bind("model").bind(repeat).bind(super::pack("{\"x\":1}")).bind(claim_no).execute(pool).await?;
        sqlx::query("INSERT INTO flow.timer(run_id,execution,firing,attempt,kind,shard,due_at) VALUES($1,0,9,0,'timeout',$2,clock_timestamp()+interval '1 hour'),($1,0,9,0,'cancel_grace',$2,clock_timestamp()+interval '1 hour'),($1,0,10,0,'retry',$2,clock_timestamp()+interval '1 hour')").bind(id).bind(shard).execute(pool).await?;
        assert_eq!(
            scarlett_runtime::flow::store::expiry::sweep(pool, 1).await?,
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT state FROM flow.step WHERE run_id=$1 AND firing=9"
            )
            .bind(id)
            .fetch_one(pool)
            .await?,
            "done"
        );
        assert_eq!(kinds(pool, id).await?, vec!["retry"]);
        let inbox_count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id=$1")
                .bind(id)
                .fetch_one(pool)
                .await?;
        assert_eq!(inbox_count, 2);
        assert_eq!(
            scarlett_runtime::flow::store::expiry::sweep(pool, 1).await?,
            0
        );
        let lease = super::lease(pool, id, "stale").await?;
        let mut stale = Save::default();
        stale.records.push(record(r#"{"stale":true}"#));
        stale.fired.push((9, 0, "timeout".into()));
        assert!(!turn::save(pool, &lease, &stale).await?);
        let body: Vec<u8> = sqlx::query_scalar(
            "SELECT body FROM flow.inbox WHERE run_id=$1 AND dedupe_key='step:0:9:0'",
        )
        .bind(id)
        .fetch_one(pool)
        .await?;
        let settlement: serde_json::Value = serde_json::from_str(&super::unpack(&body))
            .map_err(|error| sqlx::Error::Protocol(format!("invalid settlement: {error}")))?;
        assert_eq!(
            settlement.get("class").and_then(serde_json::Value::as_str),
            Some(expected)
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn safe_claim_expiry_requeues_and_retains_control_timers() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let id = run(pool, "safe").await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    sqlx::query("INSERT INTO flow.step(run_id,execution,firing,attempt,shard,queue,machine,repeat,body,state,claim_no,claimed_by,claim_until) VALUES($1,0,11,0,$2,'model','m','safe',$3,'running',1,'old',clock_timestamp()-interval '1 second')").bind(id).bind(shard).bind(super::pack("{\"x\":1}")).execute(pool).await?;
    sqlx::query("INSERT INTO flow.timer(run_id,execution,firing,attempt,kind,shard,due_at) VALUES($1,0,11,0,'timeout',$2,clock_timestamp()+interval '1 hour'),($1,0,11,0,'cancel_grace',$2,clock_timestamp()+interval '1 hour'),($1,0,12,0,'retry',$2,clock_timestamp()+interval '1 hour')").bind(id).bind(shard).execute(pool).await?;
    assert_eq!(
        scarlett_runtime::flow::store::expiry::sweep(pool, 1).await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT state FROM flow.step WHERE run_id=$1 AND firing=11"
        )
        .bind(id)
        .fetch_one(pool)
        .await?,
        "queued"
    );
    assert_eq!(
        kinds(pool, id).await?,
        vec!["cancel_grace", "retry", "timeout"]
    );
    Ok(())
}
