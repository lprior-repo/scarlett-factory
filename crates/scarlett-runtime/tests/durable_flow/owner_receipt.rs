use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::{Repeat, Worker, model::Model, results, workspace::Workspaces},
    store::{budget, expiry, steps, types::StepClaim},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

mod partial_report;
mod publication_replay;

const PROJECT: &str = "receipt-project";
const MACHINE: &str = "receipt-machine";
const PRICE: i64 = 73;
const MODEL: &str = "nodes: {summarize: {step: model, config: {prompt: 'Summarize this input'}, retry: {attempts: 3, accept_partial: true}}}";
type Test = Result<(), Box<dyn std::error::Error>>;
type Driver = Owner<StandardPolicy>;

async fn driver(pool: &PgPool, shard: i16, model_cost: i64) -> Result<Driver, sqlx::Error> {
    let policy = StandardPolicy {
        model_cost,
        ..StandardPolicy::default()
    };
    let mut driver = Owner::new(
        pool.to_owned(),
        Uuid::new_v4().to_string(),
        MACHINE.into(),
        policy,
    );
    assert!(driver.claim(shard).await?);
    driver.tick().await?;
    Ok(driver)
}

async fn start(
    pool: &PgPool,
    source: &str,
    price: i64,
) -> Result<(Uuid, i16, Driver), sqlx::Error> {
    let run = owner::start_yaml(pool, PROJECT, "receipt", source, json!({})).await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    Ok((run, shard, driver(pool, shard, price).await?))
}

async fn fund(pool: &PgPool, ceiling: i64) -> Test {
    sqlx::query("INSERT INTO flow.budget (project_id,ceiling) VALUES ($1,$2) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(PROJECT)
        .bind(ceiling)
        .execute(pool)
        .await?;
    Ok(())
}

async fn balance(pool: &PgPool) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as("SELECT reserved,spent FROM flow.budget WHERE project_id=$1")
        .bind(PROJECT)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore]
async fn model_requires_a_positive_price_and_a_budget_covering_it() -> Test {
    for (ceiling, price) in [(0, PRICE), (PRICE - 1, PRICE), (PRICE, 0)] {
        let db = super::fixture().await?;
        let pool = &db.pool;
        owner::install(pool).await?;
        fund(pool, ceiling).await?;
        let (run, shard, first) = start(pool, MODEL, price).await?;
        drop(first);
        super::expire(pool, shard).await?;
        let mut second = driver(pool, shard, price).await?;
        second.tick().await?;
        let report = owner::inspect(pool, PROJECT, run).await?;
        assert_eq!(report["active"][0]["phase"], "admission", "{report}");
        assert_eq!(report["active"][0]["node"], "summarize");
        assert_eq!(report["cost_microusd"], 0);
        assert_eq!(budget::remaining(pool, PROJECT).await?, Some(ceiling));
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM flow.step WHERE run_id=$1),
                    (SELECT count(*) FROM flow.model_receipt WHERE run_id=$1)",
        )
        .bind(run)
        .fetch_one(pool)
        .await?;
        assert_eq!(counts, (0, 0));
    }
    Ok(())
}

async fn lose_claim(pool: &PgPool, claim: &StepClaim) -> Test {
    assert_eq!(claim.claim_no, 1);
    let key = claim.key;
    let expired = sqlx::query(
        "UPDATE flow.step SET claim_until=clock_timestamp()-interval '1 second'
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
           AND claim_no=$5 AND claimed_by=$6 AND state='running'",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(claim.claim_no)
    .bind(&claim.owner)
    .execute(pool)
    .await?;
    assert_eq!(expired.rows_affected(), 1);
    assert_eq!(expiry::sweep(pool, 1).await?, 1);
    let late = results::finish(key, Outcome::new(Status::Success, json!("late result")))?;
    assert!(!steps::complete(pool, claim, &late).await?);
    Ok(())
}

async fn step_state(pool: &PgPool, run: Uuid, state: &str, claims: i64) -> Test {
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT state,claim_no FROM flow.step WHERE run_id=$1")
            .bind(run)
            .fetch_all(pool)
            .await?;
    assert_eq!(rows, [(state.to_owned(), claims)]);
    Ok(())
}

async fn finished(
    pool: &PgPool,
    run: Uuid,
    status: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], status, "{report}");
    let frames = report["timeline"].as_array().ok_or("missing timeline")?;
    for kind in ["step_started", "finished"] {
        let count = frames
            .iter()
            .flat_map(|frame| frame["events"].as_array().into_iter().flatten())
            .filter(|event| event["kind"] == kind)
            .count();
        assert_eq!(count, 1, "{kind}: {report}");
    }
    assert_eq!(report["outcomes"][0]["attempts"], 1);
    Ok(report)
}

async fn recover_model(saved: bool) -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    fund(pool, PRICE).await?;
    let (run, shard, first) = start(pool, MODEL, PRICE).await?;
    step_state(pool, run, "queued", 0).await?;
    assert_eq!(balance(pool).await?, (PRICE, 0));
    let claim = steps::claim(pool, "model", MACHINE, "lost", 30_000)
        .await?
        .ok_or("model not queued")?;
    assert_eq!(claim.repeat, Repeat::CheckFirst);
    let key = claim.key;
    assert_eq!(
        (key.run_id, key.execution, key.firing, key.attempt),
        (run, 0, 1, 1)
    );
    let outcome = if saved {
        Some(serde_json::to_vec(&Outcome::new(
            Status::Success,
            json!("saved completion"),
        ))?)
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO flow.model_receipt (run_id,execution,firing,attempt,outcome)
         VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(run)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(outcome)
    .execute(pool)
    .await?;
    lose_claim(pool, &claim).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, shard, PRICE).await?;
    step_state(pool, run, "queued", 1).await?;
    assert_eq!(balance(pool).await?, (PRICE, 0));
    let guard = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", guard.local_addr()?);
    let worker = Worker {
        pool: pool.to_owned(),
        machine: MACHINE.into(),
        owner: "replacement".into(),
        model: Some(Model::new(
            &endpoint,
            "receipt-only".into(),
            pool.to_owned(),
        )?),
        judge: None,
        publish: None,
        remote: None,
    };
    tokio::select! {
        biased;
        _ = guard.accept() => panic!("model recovery attempted an HTTP connection"),
        claimed = worker.tick("model") => assert!(claimed?),
    }
    step_state(pool, run, "done", 2).await?;
    second.tick().await?;
    step_state(pool, run, "done", 2).await?;
    let report = finished(pool, run, if saved { "success" } else { "failed" }).await?;
    if saved {
        assert_eq!(report["outcomes"][0]["output"], "saved completion");
        let replay = owner::replay_run(pool, PROJECT, run, None).await?;
        assert_eq!(replay, json!({"execution": 0, "records": report["next_seq"],
            "finished": true, "status": "success"}));
        step_state(pool, run, "done", 2).await?;
    } else {
        assert_eq!(report["outcomes"][0]["class"], "uncertain");
    }
    assert_eq!(report["cost_microusd"], PRICE);
    assert_eq!(balance(pool).await?, (0, PRICE));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn old_claim_cannot_attach_a_late_model_response_to_the_replacement() -> Test {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    fund(pool, PRICE).await?;
    let (run, _, _driver) = start(pool, MODEL, PRICE).await?;
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let worker = Worker {
        pool: pool.to_owned(),
        machine: MACHINE.into(),
        owner: "old".into(),
        model: Some(Model::new(
            &format!("http://{}", socket.local_addr()?),
            "receipt-only".into(),
            pool.to_owned(),
        )?),
        judge: None,
        publish: None,
        remote: None,
    };
    let respond = async {
        let (mut connection, _) = socket.accept().await?;
        let mut request = vec![0; 4096];
        let mut read = 0;
        loop {
            let n = connection.read(&mut request[read..]).await?;
            if n == 0 {
                return Err("missing chat request".into());
            }
            read += n;
            if request[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let headers = std::str::from_utf8(&request[..read])?.to_ascii_lowercase();
        assert!(headers.starts_with("post /v1/chat/completions "));
        assert!(headers.contains(&format!("idempotency-key: {run}:0:1:1")));
        let expired = sqlx::query(
            "UPDATE flow.step SET claim_until=clock_timestamp()-interval '1 second'
            WHERE run_id=$1 AND claim_no=1 AND claimed_by='old' AND state='running'",
        )
        .bind(run)
        .execute(pool)
        .await?;
        assert_eq!(expired.rows_affected(), 1);
        assert_eq!(expiry::sweep(pool, 1).await?, 1);
        let next = steps::claim(pool, "model", MACHINE, "new", 30_000)
            .await?
            .ok_or("claim not reassigned")?;
        assert_eq!(next.claim_no, 2);
        let body = r#"{"choices":[{"message":{"content":"late answer"}}]}"#;
        connection.write_all(format!("HTTP/1.1 200 OK\r\nX-Request-Id: stale-reply\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await?;
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let (tick, response) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(worker.tick("model"), respond)
    })
    .await?;
    response?;
    assert!(!tick?);
    step_state(pool, run, "running", 2).await?;
    let untouched: bool = sqlx::query_scalar(
        "SELECT request_id IS NULL AND outcome IS NULL
        AND NOT EXISTS (SELECT 1 FROM flow.inbox WHERE run_id=$1 AND applied_at IS NULL)
        FROM flow.model_receipt WHERE run_id=$1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert!(untouched);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn check_first_recovers_the_saved_result_without_dispatch_or_double_charge() -> Test {
    recover_model(true).await
}

#[tokio::test]
#[ignore]
async fn check_first_with_only_a_reservation_is_uncertain_without_redispatch() -> Test {
    recover_model(false).await
}

#[tokio::test]
#[ignore]
async fn never_worker_loss_survives_owner_takeover_without_another_start() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let root = tempfile::tempdir()?;
    let spaces = Workspaces::new(
        pool.to_owned(),
        MACHINE.into(),
        "spaces".into(),
        root.path().to_owned(),
        None,
    )
    .await?;
    spaces.heartbeat().await?;
    let policy = StandardPolicy {
        approve_publish: true,
        ..StandardPolicy::default()
    };
    let run = owner::start_yaml(
        pool,
        PROJECT,
        "publish-once",
        "nodes: {publish: {step: publish, config: {branch: release}}}",
        json!({}),
    )
    .await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut first = Owner::new(
        pool.to_owned(),
        "publish-owner".into(),
        MACHINE.into(),
        policy,
    );
    assert!(first.claim(shard).await?);
    first.tick().await?;
    let claim = steps::claim(pool, "publish", MACHINE, "lost", 30_000)
        .await?
        .ok_or("publish not queued")?;
    assert_eq!(claim.key.run_id, run);
    assert_eq!(claim.repeat, Repeat::Never);
    lose_claim(pool, &claim).await?;
    assert!(
        steps::claim(pool, "publish", MACHINE, "replacement", 30_000)
            .await?
            .is_none()
    );
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, shard, PRICE).await?;
    second.tick().await?;
    step_state(pool, run, "done", 1).await?;
    let report = finished(pool, run, "failed").await?;
    assert_eq!(report["outcomes"][0]["class"], "uncertain");
    assert_eq!(report["cost_microusd"], 0);
    assert!(!spaces.tick().await?);
    Ok(())
}

async fn timed_model(reply_after: Option<Duration>) -> Test {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let source = "nodes: {summarize: {step: model, config: {prompt: 'Summarize this input'}, budget: {timeout: 2s}}}";
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    fund(pool, PRICE).await?;
    let (run, _, mut driver) = start(pool, source, PRICE).await?;
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let worker = Worker {
        pool: pool.to_owned(),
        machine: MACHINE.into(),
        owner: "timed".into(),
        model: Some(Model::new(
            &format!("http://{}", socket.local_addr()?),
            "receipt-only".into(),
            pool.to_owned(),
        )?),
        judge: None,
        publish: None,
        remote: None,
    };
    let provider = async {
        let (mut connection, _) = socket.accept().await?;
        let mut request = [0; 4096];
        assert!(connection.read(&mut request).await? > 0);
        if let Some(delay) = reply_after {
            tokio::time::sleep(delay).await;
            let body = r#"{"choices":[{"message":{"content":"in time"}}]}"#;
            connection
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await?;
        }
        while connection.read(&mut request).await? > 0 {}
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let (reported, provider) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(worker.tick("model"), provider)
    })
    .await?;
    provider?;
    assert_eq!(reported?, reply_after.is_some());
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            driver.tick().await?;
            let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id=$1")
                .bind(run)
                .fetch_one(pool)
                .await?;
            if status != "running" {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    if reply_after.is_some() {
        let report = finished(pool, run, "success").await?;
        assert_eq!(report["outcomes"][0]["output"], "in time");
        step_state(pool, run, "done", 1).await?;
    } else {
        let report = finished(pool, run, "failed").await?;
        assert_eq!(report["outcomes"][0]["class"], "timeout");
        step_state(pool, run, "dropped", 1).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn model_call_is_closed_at_its_deadline_and_the_engine_reports_the_timeout() -> Test {
    timed_model(None).await
}

#[tokio::test]
#[ignore]
async fn model_answer_before_the_deadline_keeps_its_result() -> Test {
    timed_model(Some(Duration::from_secs(1))).await
}
