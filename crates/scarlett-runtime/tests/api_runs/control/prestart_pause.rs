use super::*;

#[tokio::test]
async fn finished_run_checkpoint_fork_is_refused_without_changes() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let created = start(&pool, &scope, request("finished-fork", "Finished")).await?;
    finish(&pool, created.id, "success").await?;
    let before = store.get(&scope, &id(created.id)?).await?;
    let new_id = id(api_runs::ulid_to_uuid(Ulid::new()))?;
    let result = apply(&store, &scope, created.id, Command::Fork { new_id: new_id.clone(), target: None }).await;
    assert!(matches!(result, Err(ControlError::Unsupported { .. })));
    assert_eq!(store.get(&scope, &id(created.id)?).await?, before);
    assert!(matches!(store.get(&scope, &new_id).await, Err(ControlError::NotFound)));
    Ok(())
}

#[tokio::test]
async fn concurrent_repeated_controls_are_idempotent() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let (run, mut owner) = running(&pool, &store, &scope, "repeat-controls").await?;
    let pauses = simultaneous(&store, &scope, run, Command::Pause, Command::Pause).await?;
    for result in pauses { assert_eq!(result?.result, ResultKind::Accepted); }
    owner.tick().await?;
    assert!(matches!(store.get(&scope, &id(run)?).await?.status, Status::Paused { .. }));
    let resumes = simultaneous(&store, &scope, run, Command::Unpause, Command::Unpause).await?;
    for result in resumes { assert_eq!(result?.result, ResultKind::Accepted); }
    owner.tick().await?;
    let resumed = store.get(&scope, &id(run)?).await?;
    assert!(!matches!(resumed.status, Status::Paused { .. }));
    let retry = must_apply(&store, &scope, run, Command::Unpause).await;
    assert_eq!(retry.result, ResultKind::Completed);
    assert_eq!(retry.run, resumed);
    let cancellations = simultaneous(&store, &scope, run, Command::Cancel, Command::Cancel).await?;
    for result in cancellations { assert_eq!(result?.result, ResultKind::Accepted); }
    assert_eq!(cancels(&pool, run).await?, 1);
    for _ in 0..40 {
        owner.tick().await?;
        if status(&pool, run).await? == "cancelled" { break; }
    }
    let repeated = must_apply(&store, &scope, run, Command::Cancel).await;
    assert!(matches!(repeated.run.status, Status::Failed { reason: Some(reason) } if reason == "cancelled"));
    Ok(())
}

#[tokio::test]
async fn unpause_rejects_an_unpaused_run_without_changes() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let created = start(&pool, &scope, request("unpaused", "Unpaused")).await?;
    let before = store.get(&scope, &id(created.id)?).await?;
    assert!(matches!(apply(&store, &scope, created.id, Command::Unpause).await, Err(ControlError::Conflict { .. })));
    assert_eq!(store.get(&scope, &id(created.id)?).await?, before);
    Ok(())
}

#[tokio::test]
async fn submitted_pause_blocks_dispatch_until_unpaused_and_started() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let created = start(&pool, &api_scope, gated("pause-before-start", "Paused")).await?;
    let paused = must_apply(&store, &scope, created.id, Command::Pause).await;
    assert_eq!(paused.run.status, Status::Paused { prior: Box::new(Status::Submitted) });
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1 AND project_id = $2")
        .bind(created.id).bind(scope.project()).fetch_one(&pool).await?;
    let mut owner = Owner::new(pool.clone(), "pause-before-start-owner".to_owned(), "test".to_owned(), StandardPolicy::default());
    assert!(owner.claim(shard).await?);
    for _ in 0..4 { owner.tick().await?; }
    assert!(store.get(&scope, &id(created.id)?).await?.questions.is_empty());
    let resumed = must_apply(&store, &scope, created.id, Command::Unpause).await;
    assert_eq!(resumed.run.status, Status::Submitted);
    let retry = must_apply(&store, &scope, created.id, Command::Unpause).await;
    assert_eq!(retry.run, resumed.run);
    must_apply(&store, &scope, created.id, Command::Start { resume: false }).await;
    for _ in 0..40 {
        owner.tick().await?;
        if !store.get(&scope, &id(created.id)?).await?.questions.is_empty() { return Ok(()); }
    }
    Err("unpaused run never reached its gate".into())
}
