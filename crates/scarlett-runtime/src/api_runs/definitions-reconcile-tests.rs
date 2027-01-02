#[tokio::test]
async fn startup_reconciliation_preserves_native_runs_and_grace_period_orphans() -> Result<(), Box<dyn std::error::Error>> {
    let pool = pool().await?;
    let _backfill = DEFINITION_BACKFILL_TEST.lock().await;
    let org = format!("reconcile-{}", Uuid::new_v4());
    let project = ProjectScope::new(org.as_str(), Uuid::new_v4());
    let stored = version(&pool, &project).await?;

    let (null_definition, null_request, null_digest) = pending_definition(&stored, "Null digest")?;
    store_interrupted(
        &pool,
        &project,
        &null_definition,
        &null_request,
        &null_request,
    )
    .await?;
    sqlx::query(
        "UPDATE public.scarlett_api_run_definitions SET request_digest = NULL
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(null_definition.run_id.to_string())
    .execute(&pool)
    .await?;

    let (mismatch_definition, mismatch_request, mismatch_digest) =
        pending_definition(&stored, "Mismatched digest")?;
    let mut native_request = mismatch_request.clone();
    native_request.goal = Some("Changed native request".to_owned());
    let native_mismatch_digest =
        super::super::definitions_pg::digest_of(&mismatch_definition, &native_request);
    assert_ne!(mismatch_digest, native_mismatch_digest);
    store_interrupted(
        &pool,
        &project,
        &mismatch_definition,
        &mismatch_request,
        &native_request,
    )
    .await?;

    let (live_definition, live_request, live_digest) =
        pending_definition(&stored, "Matching digest")?;
    store_interrupted(
        &pool,
        &project,
        &live_definition,
        &live_request,
        &live_request,
    )
    .await?;

    let (young_definition, young_request, young_digest) =
        pending_definition(&stored, "Young orphan")?;
    store_pending(&pool, &project, &young_definition, &young_request).await?;
    let (old_definition, old_request, _) = pending_definition(&stored, "Old orphan")?;
    store_pending(&pool, &project, &old_definition, &old_request).await?;
    sqlx::query(
        "UPDATE public.scarlett_api_run_definitions
         SET created_at = now() - interval '2 hours'
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(old_definition.run_id.to_string())
    .execute(&pool)
    .await?;

    let resolved = super::super::definitions_pg::reconcile_scoped(&pool, Some(org.as_str()))
        .await?;
    assert_eq!(resolved, 4);

    let (native_id, started, digest) = definition_row(&pool, &project, null_definition.run_id)
        .await?.ok_or("missing run definition row")?;
    assert_eq!(
        native_id,
        Some(super::super::ulid_to_uuid(null_definition.run_id.0))
    );
    assert!(started);
    assert_eq!(digest.as_deref(), Some(null_digest.as_slice()));
    assert_eq!(
        get(&pool, &project, null_definition.run_id)
            .await?
            .run_id,
        null_definition.run_id
    );

    let (native_id, started, digest) = definition_row(&pool, &project, mismatch_definition.run_id)
        .await?.ok_or("missing run definition row")?;
    assert_eq!(
        native_id,
        Some(super::super::ulid_to_uuid(mismatch_definition.run_id.0))
    );
    assert!(started);
    assert_eq!(digest.as_deref(), Some(mismatch_digest.as_slice()));
    assert!(matches!(
        get(&pool, &project, mismatch_definition.run_id).await,
        Err(DefinitionError::NotFound(_))
    ));
    let run_scope = Scope::new(project.org(), project.project().to_string())?;
    let native = super::super::get(
        &pool,
        &run_scope,
        super::super::ulid_to_uuid(mismatch_definition.run_id.0),
    )
    .await?;
    assert_eq!(native.context.ok_or("missing run context")?["goal"], "Changed native request");
    let stored_native_digest: Vec<u8> = sqlx::query_scalar(
        "SELECT request_digest FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project().to_string())
    .bind(super::super::ulid_to_uuid(mismatch_definition.run_id.0))
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_native_digest, native_mismatch_digest);

    let (native_id, started, digest) = definition_row(&pool, &project, live_definition.run_id)
        .await?.ok_or("missing run definition row")?;
    assert_eq!(
        native_id,
        Some(super::super::ulid_to_uuid(live_definition.run_id.0))
    );
    assert!(started);
    assert_eq!(digest.as_deref(), Some(live_digest.as_slice()));
    assert_eq!(
        get(&pool, &project, live_definition.run_id)
            .await?
            .run_id,
        live_definition.run_id
    );

    let (native_id, started, digest) = definition_row(&pool, &project, young_definition.run_id)
        .await?.ok_or("missing run definition row")?;
    assert_eq!(native_id, None);
    assert!(!started);
    assert_eq!(digest.as_deref(), Some(young_digest.as_slice()));
    assert!(
        definition_row(&pool, &project, old_definition.run_id)
            .await?
            .is_none()
    );
    assert_eq!(
        super::super::definitions_pg::reconcile_scoped(&pool, Some(org.as_str()))
            .await?,
        0
    );
    Ok(())
}
