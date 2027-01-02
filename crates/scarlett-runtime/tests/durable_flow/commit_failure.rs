use scarlett_runtime::flow::store::{
    history,
    turn,
    types::{QueuedStep, Record, Repeat, Save},
};
use sqlx::{PgPool, Row};

const PROJECT: &str = "commit-failure";

fn turn_save(applied: Vec<i64>, event: &str, reserve: i64) -> Save {
    Save {
        applied,
        records: vec![Record {
            origin: "host".into(),
            body: format!("{{\"event\":\"{event}\"}}"),
        }],
        reserve,
        snapshot: None,
        ..Save::default()
    }
}

async fn close_budget(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    Ok(())
}

async fn open_budget(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE flow.budget SET ceiling = 1 WHERE project_id = $1")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    Ok(())
}

async fn count_rows(pool: &PgPool, table: &str, run_id: uuid::Uuid) -> Result<i64, sqlx::Error> {
    let row = sqlx::query(&format!(
        "SELECT count(*) AS n FROM flow.{table} WHERE run_id = $1"
    ))
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    row.try_get("n")
}

#[tokio::test]
#[ignore]
async fn failed_commit_emits_no_terminal_verdict() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id =
        crate::seed_run(pool, PROJECT, "verdict", "{}", 1, "{\"input\":1}", None).await?;
    let lease = super::lease(pool, run_id, "commit-verdict-failed").await?;
    close_budget(pool).await?;
    assert!(turn::save(pool, &lease, &turn_save(Vec::new(), "charged", 1))
        .await
        .is_err());
    let row = sqlx::query(
        "SELECT status, result IS NULL AS no_result, finished_at IS NULL AS open \
         FROM flow.run WHERE run_id = $1 AND project_id = $2",
    )
    .bind(run_id)
    .bind(PROJECT)
    .fetch_one(pool)
    .await?;
    let status: String = row.try_get("status")?;
    assert!(!matches!(
        status.as_str(),
        "success" | "failed" | "cancelled" | "halted"
    ));
    assert!(row.try_get::<bool, _>("no_result")?);
    assert!(row.try_get::<bool, _>("open")?);
    open_budget(pool).await?;
    assert!(turn::save(pool, &lease, &turn_save(Vec::new(), "charged", 1)).await?);
    let lease = super::lease(pool, run_id, "commit-verdict-finish").await?;
    let finish = Save {
        finish: Some(("success".into(), "{\"ok\":true}".into())),
        ..turn_save(Vec::new(), "finished", 0)
    };
    assert!(turn::save(pool, &lease, &finish).await?);
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(status, "success");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn failed_commit_leaves_effects_and_history_aligned() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id =
        crate::seed_run(pool, PROJECT, "history", "{}", 1, "{\"input\":1}", None).await?;
    let lease = super::lease(pool, run_id, "commit-history-failed").await?;
    close_budget(pool).await?;
    let failing = Save {
        steps: vec![QueuedStep {
            firing: 3,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        ..turn_save(Vec::new(), "rejected", 1)
    };
    assert!(turn::save(pool, &lease, &failing).await.is_err());
    let (_, records) = history::load(pool, &lease).await?;
    assert!(records.is_empty());
    assert_eq!(count_rows(pool, "record", run_id).await?, 0);
    assert_eq!(count_rows(pool, "step", run_id).await?, 0);
    open_budget(pool).await?;
    let committed = Save {
        steps: vec![QueuedStep {
            firing: 3,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        records: vec![
            Record {
                origin: "host".into(),
                body: "{\"event\":\"first\"}".into(),
            },
            Record {
                origin: "engine".into(),
                body: "{\"event\":\"second\"}".into(),
            },
        ],
        reserve: 1,
        snapshot: None,
        ..Save::default()
    };
    let lease = super::lease(pool, run_id, "commit-history-retry").await?;
    assert!(turn::save(pool, &lease, &committed).await?);
    let lease = super::lease(pool, run_id, "commit-history-read").await?;
    let (_, records) = history::load(pool, &lease).await?;
    let bodies: Vec<&str> = records.iter().map(|record| record.body.as_str()).collect();
    assert_eq!(bodies, ["{\"event\":\"first\"}", "{\"event\":\"second\"}"]);
    let suffix = history::tail(pool, &lease, 1).await?;
    assert_eq!(suffix.len(), 1);
    assert_eq!(suffix[0].body, "{\"event\":\"second\"}");
    assert_eq!(count_rows(pool, "step", run_id).await?, 1);
    Ok(())
}
