use scarlett_runtime::flow::store::{
    turn,
    types::{Lease, QueuedStep, Record, Repeat, Save},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn setup_run(
    pool: &PgPool,
    project: &str,
    key: &str,
) -> Result<(Uuid, Lease, i64), sqlx::Error> {
    let run_id = crate::seed_run(pool, project, key, "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run_id, "mixed-budget-owner").await?;
    let inbox_id = sqlx::query_scalar::<_, i64>(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id LIMIT 1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    Ok((run_id, lease, inbox_id))
}

fn save(inbox_id: i64, cost: i64, firing: i64) -> Save {
    Save {
        applied: vec![inbox_id],
        records: vec![Record {
            origin: "host".into(),
            body: format!("{{\"firing\":{firing},\"cost\":{cost}}}"),
        }],
        steps: vec![QueuedStep {
            firing,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        reserve: cost,
        ..Save::default()
    }
}

async fn counts(pool: &PgPool, run_id: Uuid) -> Result<(i64, i64, i64, i64), sqlx::Error> {
    let row = sqlx::query(
        "SELECT
            (SELECT count(*) FROM flow.record WHERE run_id = $1) AS records,
            (SELECT count(*) FROM flow.step WHERE run_id = $1) AS steps,
            (SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NOT NULL) AS applied,
            (SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL) AS pending",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("records")?,
        row.try_get("steps")?,
        row.try_get("applied")?,
        row.try_get("pending")?,
    ))
}

async fn rollback_state(
    pool: &PgPool,
    run_id: Uuid,
) -> Result<(i64, i64, i64, i64, String), sqlx::Error> {
    let row = sqlx::query(
        "SELECT next_seq, log_bytes, status,
                (SELECT count(*) FROM flow.timer WHERE run_id = $1) AS timers,
                (SELECT count(*) FROM flow.scope WHERE run_id = $1) AS scopes
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("next_seq")?,
        row.try_get("log_bytes")?,
        row.try_get("timers")?,
        row.try_get("scopes")?,
        row.try_get("status")?,
    ))
}

async fn run_batch(
    pool: &PgPool,
    budgets: &[(&str, i64)],
    costs: [i64; 3],
) -> Result<([Uuid; 3], Result<bool, sqlx::Error>), sqlx::Error> {
    for (project, ceiling) in budgets {
        sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, $2, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
            .bind(project)
            .bind(ceiling)
            .execute(pool)
            .await?;
    }
    let (first, lease_a, inbox_a) = setup_run(pool, "mixed-budget-a", "a").await?;
    let (second, lease_b, inbox_b) = setup_run(pool, "mixed-budget-a", "b").await?;
    let (third, lease_c, inbox_c) = setup_run(pool, "mixed-budget-b", "c").await?;
    let save_a = save(inbox_a, costs[0], 1);
    let save_b = save(inbox_b, costs[1], 2);
    let save_c = save(inbox_c, costs[2], 3);
    let saved = turn::save_batch(
        pool,
        &[
            (&lease_a, &save_a),
            (&lease_b, &save_b),
            (&lease_c, &save_c),
        ],
    )
    .await;
    Ok(([first, second, third], saved))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn mixed_project_budget_batch_is_atomic_at_exact_fit_and_on_rejection()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (runs, saved) = run_batch(
        pool,
        &[("mixed-budget-a", 5), ("mixed-budget-b", 4)],
        [2, 3, 4],
    )
    .await?;
    assert!(saved.is_ok_and(|saved| saved));
    for run_id in runs {
        assert_eq!(counts(pool, run_id).await?, (1, 1, 1, 0));
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'mixed-budget-a'"
        )
        .fetch_one(pool)
        .await?,
        5
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'mixed-budget-b'"
        )
        .fetch_one(pool)
        .await?,
        4
    );

    let db = super::fixture().await?;
    let pool = &db.pool;
    let (runs, error) = run_batch(
        pool,
        &[("mixed-budget-a", 5), ("mixed-budget-b", 4)],
        [2, 4, 4],
    )
    .await?;
    assert!(matches!(error, Err(sqlx::Error::Protocol(message)) if message == "budget_conflict"));
    for run_id in runs {
        assert_eq!(counts(pool, run_id).await?, (0, 0, 0, 1));
        assert_eq!(
            rollback_state(pool, run_id).await?,
            (0, 0, 0, 0, "waiting-budget".to_owned())
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'mixed-budget-a'"
        )
        .fetch_one(pool)
        .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'mixed-budget-b'"
        )
        .fetch_one(pool)
        .await?,
        0
    );

    let db = super::fixture().await?;
    let pool = &db.pool;
    let (runs, error) = run_batch(
        pool,
        &[("mixed-budget-a", 5), ("mixed-budget-b", 3)],
        [2, 3, 4],
    ).await?;
    assert!(matches!(error, Err(sqlx::Error::Protocol(message)) if message == "budget_conflict"));
    for run_id in runs {
        assert_eq!(counts(pool, run_id).await?, (0, 0, 0, 1));
        assert_eq!(
            rollback_state(pool, run_id).await?,
            (0, 0, 0, 0, "waiting-budget".to_owned())
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'mixed-budget-a'"
        )
        .fetch_one(pool)
        .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'mixed-budget-b'"
        )
        .fetch_one(pool)
        .await?,
        0
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn mixed_project_remaining_budget_rejects_aggregate_then_commits_exact_fit()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget(project_id, ceiling, reserved) VALUES
            ('mixed-remaining-a', 10, 5), ('mixed-remaining-b', 4, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let (first, lease_a, inbox_a) = setup_run(pool, "mixed-remaining-a", "a").await?;
    let (second, lease_b, inbox_b) = setup_run(pool, "mixed-remaining-a", "b").await?;
    let (third, lease_c, inbox_c) = setup_run(pool, "mixed-remaining-b", "c").await?;
    let saves = [
        save(inbox_a, 2, 1),
        save(inbox_b, 4, 2),
        save(inbox_c, 4, 3),
    ];
    let leases = [&lease_a, &lease_b, &lease_c];
    let batch = [
        (leases[0], &saves[0]),
        (leases[1], &saves[1]),
        (leases[2], &saves[2]),
    ];
    let error = turn::save_batch(pool, &batch).await;
    assert!(matches!(error, Err(sqlx::Error::Protocol(message)) if message == "budget_conflict"));
    for run_id in [first, second, third] {
        assert_eq!(counts(pool, run_id).await?, (0, 0, 0, 1));
        assert_eq!(
            rollback_state(pool, run_id).await?,
            (0, 0, 0, 0, "waiting-budget".to_owned())
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'mixed-remaining-a'"
        )
        .fetch_one(pool)
        .await?,
        5
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'mixed-remaining-b'"
        )
        .fetch_one(pool)
        .await?,
        0
    );

    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget(project_id, ceiling, reserved) VALUES
            ('mixed-remaining-a', 10, 5), ('mixed-remaining-b', 4, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let (first, lease_a, inbox_a) = setup_run(pool, "mixed-remaining-a", "a").await?;
    let (second, lease_b, inbox_b) = setup_run(pool, "mixed-remaining-a", "b").await?;
    let (third, lease_c, inbox_c) = setup_run(pool, "mixed-remaining-b", "c").await?;
    let saves = [
        save(inbox_a, 2, 1),
        save(inbox_b, 3, 2),
        save(inbox_c, 4, 3),
    ];
    let leases = [&lease_a, &lease_b, &lease_c];
    let batch = [
        (leases[0], &saves[0]),
        (leases[1], &saves[1]),
        (leases[2], &saves[2]),
    ];
    assert!(turn::save_batch(pool, &batch).await?);
    for run_id in [first, second, third] {
        assert_eq!(counts(pool, run_id).await?, (1, 1, 1, 0));
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'mixed-remaining-a'"
        )
        .fetch_one(pool)
        .await?,
        10
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'mixed-remaining-b'"
        )
        .fetch_one(pool)
        .await?,
        4
    );
    Ok(())
}
