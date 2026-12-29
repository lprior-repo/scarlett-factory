use scarlett_runtime::flow::store::{codec, history, projects, runs, types::Record};
use sqlx::PgPool;
use uuid::Uuid;

async fn started(pool: &PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, project, key, "{\"graph\":true}", 1, "{}", None).await
}

async fn write_turns(
    pool: &PgPool,
    run: Uuid,
    turns: &[(i64, Vec<Record>)],
    next_seq: i64,
) -> Result<(), sqlx::Error> {
    let mut log_bytes = 0_i64;
    for (first_seq, records) in turns {
        let body =
            codec::encode(records).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        log_bytes += body.len() as i64;
        sqlx::query(
            "INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, $2, $3, $4)",
        )
        .bind(run)
        .bind(first_seq)
        .bind(i32::try_from(records.len()).map_err(|error| sqlx::Error::Protocol(error.to_string()))?)
        .bind(body)
        .execute(pool)
        .await?;
    }
    sqlx::query("UPDATE flow.run SET next_seq = $2, log_bytes = $3 WHERE run_id = $1")
        .bind(run)
        .bind(next_seq)
        .bind(log_bytes)
        .execute(pool)
        .await?;
    Ok(())
}

fn record(n: i32) -> Record {
    Record {
        origin: if n % 2 == 0 { "host" } else { "engine" }.into(),
        body: format!("{{\"n\":{n}}}"),
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn history_crosses_turn_pages_in_order_and_tail_rejects_gap() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = started(pool, "cold-history", "pages").await?;
    let turns = vec![
        (0, vec![record(0), record(1)]),
        (2, vec![record(2), record(3)]),
        (4, vec![record(4), record(5)]),
    ];
    write_turns(pool, run, &turns, 6).await?;
    let lease = super::lease(pool, run, "cold-page-history").await?;
    let (_, loaded) = history::load(pool, &lease).await?;
    assert_eq!(loaded, (0..6).map(|n| record(n as i32)).collect::<Vec<_>>());
    assert_eq!(
        history::tail(pool, &lease, 3).await?,
        (3..6).map(|n| record(n as i32)).collect::<Vec<_>>()
    );
    sqlx::query("DELETE FROM flow.record WHERE run_id = $1 AND first_seq = 2")
        .bind(run)
        .execute(pool)
        .await?;
    let load = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        history::load(pool, &lease),
    )
    .await
    .expect("history load must terminate on a missing middle turn");
    assert!(load.is_err());
    let tail = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        history::tail(pool, &lease, 0),
    )
    .await
    .expect("history tail must terminate on a missing middle turn");
    assert!(tail.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn project_reads_cross_turn_pages_preserve_boundaries_and_isolation()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let first = started(pool, "cold-project-a", "pages").await?;
    let second = started(pool, "cold-project-b", "pages").await?;
    let turns = vec![
        (0, vec![record(0), record(1)]),
        (2, vec![record(2), record(3)]),
        (4, vec![record(4), record(5)]),
    ];
    write_turns(pool, first, &turns, 6).await?;
    write_turns(pool, second, &[(0, vec![record(90)])], 1).await?;
    assert_eq!(
        projects::records(pool, "cold-project-a", first, 0, -1, 99).await?,
        (0..6).map(|n| record(n as i32)).collect::<Vec<_>>()
    );
    assert_eq!(
        projects::records(pool, "cold-project-a", first, 0, 1, 3).await?,
        (2..5).map(|n| record(n as i32)).collect::<Vec<_>>()
    );
    assert_eq!(
        projects::records(pool, "cold-project-a", first, 0, 4, 2).await?,
        (5..6).map(|n| record(n as i32)).collect::<Vec<_>>()
    );
    assert!(
        projects::records(pool, "cold-project-b", first, 0, -1, 99)
            .await?
            .is_empty()
    );
    assert_eq!(
        projects::records(pool, "cold-project-b", second, 0, -1, 99).await?,
        vec![record(90)]
    );
    sqlx::query("DELETE FROM flow.record WHERE run_id = $1 AND first_seq = 2")
        .bind(first)
        .execute(pool)
        .await?;
    assert!(
        projects::records(pool, "cold-project-a", first, 0, -1, 99)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn project_reads_reject_overlapping_turn_prefixes() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = started(pool, "cold-project-overlap", "pages").await?;
    write_turns(pool, run, &[(0, vec![record(0), record(1)])], 3).await?;
    let body =
        codec::encode(&[record(2)]).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    sqlx::query(
        "INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, 1, 2, $2)",
    )
    .bind(run)
    .bind(body)
    .execute(pool)
    .await?;
    assert!(
        projects::records(pool, "cold-project-overlap", run, 0, -1, 100)
            .await
            .is_err()
    );
    assert!(
        projects::records(pool, "cold-project-overlap", run, 0, 1, 100)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn project_reads_cap_limit_across_stored_turn_pages() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = started(pool, "cold-project-limit", "pages").await?;
    let turns = (0..3)
        .map(|page| {
            let first = page * 40;
            (
                first,
                (0..40)
                    .map(|offset| record(first as i32 + offset))
                    .collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    write_turns(pool, run, &turns, 120).await?;
    let page = projects::records(pool, "cold-project-limit", run, 0, -1, 1000).await?;
    assert_eq!(page.len(), 100);
    assert_eq!(page, (0..100).map(record).collect::<Vec<_>>());
    Ok(())
}
