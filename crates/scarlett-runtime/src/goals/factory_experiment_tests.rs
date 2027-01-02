use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn concurrent_trials_are_exclusive_and_rollback_survives_reconnect(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await?;
    seed_baseline(&pool, 20).await?;
    observe(&pool, 21, 100.0).await?;
    let (a, b) = tokio::join!(apply(&pool, "org", "product", "owner", start()), apply(&pool, "org", "product", "owner", start()));
    let id = match (a,b) {
        (Ok(record), Err(ExperimentError::Active)) | (Err(ExperimentError::Active), Ok(record)) => record.experiment_id,
        _ => return Err("expected exactly one active experiment".into()),
    };
    let same_database = pool.connect_options();
    pool.close().await;
    let restarted = sqlx::postgres::PgPoolOptions::new().connect_with((*same_database).clone()).await?;
    assert_eq!(live_capacity(&restarted).await?, 2);
    assert!(matches!(apply(&restarted, "other", "product", "owner", FactoryExperiment::RollBack { experiment_id: id }).await,
        Err(ExperimentError::NotActive)));
    apply(&restarted, "org", "product", "owner", FactoryExperiment::RollBack { experiment_id: id }).await?;
    assert_eq!(live_capacity(&restarted).await?, 4);
    assert!(matches!(apply(&restarted, "org", "product", "owner", start()).await, Err(ExperimentError::SignalUsed)));
    observe(&restarted, 22, 200.0).await?;
    let new_id = apply(&restarted, "org", "product", "owner", start()).await?;
    assert_ne!(id, new_id.experiment_id);
    let stored = apply(&restarted, "org", "product", "owner", FactoryExperiment::Inspect { experiment_id: id }).await?;
    let produced = stored.signal_produced_at.ok_or("missing durable signal time")?;
    assert_eq!(produced.timestamp(), 21);
    assert_eq!(stored.feedback_delay_ms, Some((stored.acted_at - produced).num_milliseconds()));
    assert!(stored.acted_at > produced);
    Ok(())
}

async fn schema(pool: &PgPool) -> sqlx::Result<()> {
    for sql in [include_str!("../../../../migrations/0566-station-flow.sql"),
        include_str!("../../../../migrations/0581-factory-experiments.sql"),
        include_str!("../../../../migrations/0581-factory-experiments.sql"),
        include_str!("../../../../migrations/0522-goal-outcome-samples.sql"),
        include_str!("../../../../migrations/0584-factory-control-signals.sql"),
        include_str!("../../../../migrations/0584-factory-control-signals.sql"),
        include_str!("../../../../migrations/0586-factory-experiment-signal-times.sql"),
        include_str!("../../../../migrations/0586-factory-experiment-signal-times.sql"),
        include_str!("../../../../migrations/0587-factory-capacity-triage.sql"),
        include_str!("../../../../migrations/0587-factory-capacity-triage.sql"),
        include_str!("../../../../migrations/whole-schema-work-items.sql"),
        include_str!("../../../../migrations/whole-schema-boards.sql"),
        "INSERT INTO board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind)
           VALUES (gen_random_uuid(),'org','product','work','inbox',1,'Inbox','resting');
         INSERT INTO factory_station_limits VALUES ('org','product','work','outcome',4);"] {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    Ok(())
}

fn start() -> FactoryExperiment {
    FactoryExperiment::Start { lane: "work".into(), station: TrialStation::Outcome, capacity: 2,
        objective_id: "delivery".into(), key_result_id: "latency".into() }
}

async fn observe(pool: &PgPool, ordinal: i32, value: f64) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO factory_goal_outcome_samples
        (org_id,project_id,objective_id,key_result_id,work_item_id,commit_id,value,sampled_at)
        VALUES ('org','product','delivery','latency','item',$1::int::text,$2,to_timestamp($1::int))")
        .bind(ordinal).bind(value).execute(pool).await?;
    Ok(())
}

async fn seed_baseline(pool: &PgPool, count: i32) -> sqlx::Result<()> {
    for ordinal in 1..=count { observe(pool, ordinal, 10.0).await?; }
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn trial_requires_a_change_outside_twenty_prior_product_samples(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await?;
    seed_baseline(&pool, 19).await?;
    observe(&pool, 20, 11.0).await?;
    sqlx::query("INSERT INTO factory_goal_outcome_samples
        (org_id,project_id,objective_id,key_result_id,work_item_id,commit_id,value)
        VALUES ('org','other','delivery','latency','item','1',0)").execute(&pool).await?;
    assert!(matches!(apply(&pool, "org", "product", "owner", start()).await, Err(ExperimentError::InsufficientEvidence)));
    observe(&pool, 21, 10.0).await?;
    assert!(matches!(apply(&pool, "org", "product", "owner", start()).await, Err(ExperimentError::WithinLimits)));
    assert_eq!(live_capacity(&pool).await?, 4);
    observe(&pool, 0, 1_000_000.0).await?;
    observe(&pool, 22, 20.0).await?;
    apply(&pool, "org", "product", "owner", start()).await?;
    assert_eq!(live_capacity(&pool).await?, 2);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn repeated_capacity_raises_restore_the_limit_and_open_one_triage(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await?;
    seed_baseline(&pool, 20).await?;
    let raise = || FactoryExperiment::Start { lane: "work".into(), station: TrialStation::Outcome, capacity: 5,
        objective_id: "delivery".into(), key_result_id: "latency".into() };
    for (ordinal, value) in [(21, 100.0), (22, 1000.0)] {
        observe(&pool, ordinal, value).await?;
        let trial = apply(&pool, "org", "product", "owner", raise()).await?;
        assert_eq!(live_capacity(&pool).await?, 5);
        apply(&pool, "org", "product", "owner", FactoryExperiment::RollBack { experiment_id: trial.experiment_id }).await?;
        assert_eq!(live_capacity(&pool).await?, 4);
    }
    observe(&pool, 23, 10_000.0).await?;
    for _ in 0..2 {
        assert!(matches!(apply(&pool, "org", "product", "owner", raise()).await, Err(ExperimentError::Oscillating)));
    }
    assert_eq!(live_capacity(&pool).await?, 4);
    let work: Vec<(String, String)> = sqlx::query_as("SELECT w.title,b.stages->>0 FROM factory_board_items b
        JOIN factory_work_items w ON w.id::text=b.work_item_id AND w.org_id=b.org_id AND w.factory_project_id=b.factory_project_id
        WHERE b.org_id='org' AND b.factory_project_id='product' AND b.metadata->>'flowItem'='triage'").fetch_all(&pool).await?;
    assert_eq!(work, vec![("Investigate capacity oscillation".into(), "inbox".into())]);
    Ok(())
}

async fn live_capacity(pool: &PgPool) -> sqlx::Result<i64> {
    sqlx::raw_sql("CREATE TABLE IF NOT EXISTS factory_open_runs (kickoff_id text, ended_at timestamptz, closed_at timestamptz);
        CREATE TABLE IF NOT EXISTS factory_station_external_leases (org_id text, factory_project_id text, lane text, station text, expires_at timestamptz);")
        .execute(pool).await?;
    let mut conn = pool.acquire().await?;
    let (_, cap) = crate::pg::station_external::load(&mut conn, "org", "product", "work", "outcome").await?;
    Ok(cap)
}
