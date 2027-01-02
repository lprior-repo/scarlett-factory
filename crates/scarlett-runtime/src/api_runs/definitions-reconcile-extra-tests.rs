async fn raw_definition_row(
    pool: &PgPool,
    project: &ProjectScope,
    run_id: &str,
) -> Result<Option<(Option<Uuid>, bool, Option<Vec<u8>>)>, Box<dyn std::error::Error>> {
    sqlx::query_as(
        "SELECT native_run_id, started_at IS NOT NULL AS started, request_digest
         FROM public.scarlett_api_run_definitions
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

async fn rename_definition(pool: &PgPool, project: &ProjectScope, from: Ulid, to: &str) -> Result<(), Box<dyn std::error::Error>> {
    sqlx::query(
        "UPDATE public.scarlett_api_run_definitions SET run_id = $4
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(from.to_string())
    .bind(to)
    .execute(pool)
    .await?;
    Ok(())
}

async fn age_definition(pool: &PgPool, project: &ProjectScope, run_id: &str, age: &str) -> Result<(), Box<dyn std::error::Error>> {
    sqlx::query(
        "UPDATE public.scarlett_api_run_definitions
         SET created_at = now() - ($4::text)::interval
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(run_id)
    .bind(age)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn malformed_id_between_valid_rows_is_skipped_by_reconciliation() -> Result<(), Box<dyn std::error::Error>> {
    let pool = pool().await?;
    let org = format!("reconcile-malformed-{}", Uuid::new_v4());
    let project = ProjectScope::new(org.as_str(), Uuid::new_v4());
    let stored = version(&pool, &project).await?;
    let (first, first_request, _) = pending_definition(&stored, "First valid orphan")?;
    store_pending(&pool, &project, &first, &first_request).await?;
    let (malformed, malformed_request, malformed_digest) =
        pending_definition(&stored, "Malformed orphan")?;
    store_pending(&pool, &project, &malformed, &malformed_request).await?;
    let (last, last_request, _) = pending_definition(&stored, "Last valid orphan")?;
    store_pending(&pool, &project, &last, &last_request).await?;
    let malformed_id = "not-a-ulid";
    rename_definition(&pool, &project, malformed.run_id, malformed_id).await?;
    age_definition(&pool, &project, &first.run_id.to_string(), "3 hours").await?;
    age_definition(&pool, &project, malformed_id, "2 hours").await?;
    age_definition(&pool, &project, &last.run_id.to_string(), "90 minutes").await?;

    let resolved = super::super::definitions_pg::reconcile_scoped(&pool, Some(org.as_str()))
        .await?;
    assert_eq!(resolved, 2);
    let (native_id, started, digest) = raw_definition_row(&pool, &project, malformed_id)
        .await?.ok_or("missing run definition row")?;
    assert_eq!(native_id, None);
    assert!(!started);
    assert_eq!(digest.as_deref(), Some(malformed_digest.as_slice()));
    assert!(
        raw_definition_row(&pool, &project, &first.run_id.to_string())
            .await?
            .is_none()
    );
    assert!(
        raw_definition_row(&pool, &project, &last.run_id.to_string())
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

#[tokio::test]
async fn workflow_backfill_skips_malformed_id_between_valid_rows() -> Result<(), Box<dyn std::error::Error>> {
    let pool = pool().await?;
    let _backfill = DEFINITION_BACKFILL_TEST.lock().await;
    let org = format!("backfill-malformed-{}", Uuid::new_v4());
    let project = ProjectScope::new(org.as_str(), Uuid::new_v4());
    let stored = version(&pool, &project).await?;
    let (first, first_request, _) = pending_definition(&stored, "First valid run")?;
    store_interrupted(&pool, &project, &first, &first_request, &first_request).await?;
    let (malformed, malformed_request, malformed_digest) =
        pending_definition(&stored, "Malformed run")?;
    store_interrupted(
        &pool,
        &project,
        &malformed,
        &malformed_request,
        &malformed_request,
    )
    .await?;
    let (last, last_request, _) = pending_definition(&stored, "Last valid run")?;
    store_interrupted(&pool, &project, &last, &last_request, &last_request).await?;
    let malformed_id = "also-not-a-ulid";
    rename_definition(&pool, &project, malformed.run_id, malformed_id).await?;

    sqlx::raw_sql(include_str!(
        "../../../../migrations/0120-api-workflow-versions.sql"
    ))
    .execute(&pool)
    .await?;

    for definition in [&first, &last] {
        let (native_id, started, _) =
            raw_definition_row(&pool, &project, &definition.run_id.to_string())
                .await?.ok_or("missing run definition row")?;
        assert_eq!(
            native_id,
            Some(super::super::ulid_to_uuid(definition.run_id.0))
        );
        assert!(started);
    }
    let (native_id, started, digest) = raw_definition_row(&pool, &project, malformed_id)
        .await?.ok_or("missing run definition row")?;
    assert_eq!(native_id, None);
    assert!(!started);
    assert_eq!(digest.as_deref(), Some(malformed_digest.as_slice()));
    Ok(())
}
fn aliased_id(id: Ulid) -> Result<String, Box<dyn std::error::Error>> {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let text = id.to_string();
    let first = text.as_bytes()[0];
    let value = ALPHABET.iter().position(|symbol| *symbol == first).ok_or("invalid first ULID character")?;
    let alias = if value + 8 < ALPHABET.len() {
        value + 8
    } else {
        value - 8
    };
    assert_ne!(alias, value);
    assert_eq!(alias % 8, value % 8);
    Ok(format!("{}{}", ALPHABET[alias] as char, &text[1..]))
}

async fn remove_definition(pool: &PgPool, project: &ProjectScope, run_id: Ulid) -> Result<(), Box<dyn std::error::Error>> {
    sqlx::query(
        "DELETE FROM public.scarlett_api_run_definitions
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(run_id.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

async fn native_run_count(pool: &PgPool, project: &ProjectScope, run_id: Uuid) -> Result<i64, Box<dyn std::error::Error>> {
    sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project().to_string())
    .bind(run_id)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

#[tokio::test]
async fn overflowing_first_character_is_never_linked_or_deleted() -> Result<(), Box<dyn std::error::Error>> {
    let pool = pool().await?;
    let org = format!("reconcile-overflow-{}", Uuid::new_v4());
    let project = ProjectScope::new(org.as_str(), Uuid::new_v4());
    let stored = version(&pool, &project).await?;

    let (twin, twin_request, _) = pending_definition(&stored, "Twin native run")?;
    store_interrupted(&pool, &project, &twin, &twin_request, &twin_request).await?;
    remove_definition(&pool, &project, twin.run_id).await?;
    let twin_uuid = super::super::ulid_to_uuid(twin.run_id.0);
    let aliased_twin = aliased_id(twin.run_id)?;

    let (damaged, damaged_request, damaged_digest) =
        pending_definition(&stored, "Damaged twin alias")?;
    store_pending(&pool, &project, &damaged, &damaged_request).await?;
    rename_definition(&pool, &project, damaged.run_id, &aliased_twin).await?;

    let (orphan, orphan_request, orphan_digest) = pending_definition(&stored, "Damaged orphan")?;
    store_pending(&pool, &project, &orphan, &orphan_request).await?;
    let aliased_orphan = aliased_id(orphan.run_id)?;
    rename_definition(&pool, &project, orphan.run_id, &aliased_orphan).await?;

    for run_id in [&aliased_twin, &aliased_orphan] {
        age_definition(&pool, &project, run_id, "2 hours").await?;
    }

    let resolved = super::super::definitions_pg::reconcile_scoped(&pool, Some(org.as_str()))
        .await?;
    assert_eq!(resolved, 0);

    for (run_id, digest) in [
        (&aliased_twin, &damaged_digest),
        (&aliased_orphan, &orphan_digest),
    ] {
        let (native_id, started, stored_digest) =
            raw_definition_row(&pool, &project, run_id).await?.ok_or("missing run definition row")?;
        assert_eq!(native_id, None);
        assert!(!started);
        assert_eq!(stored_digest.as_deref(), Some(digest.as_slice()));
    }
    assert_eq!(native_run_count(&pool, &project, twin_uuid).await?, 1);
    assert_eq!(
        super::super::definitions_pg::reconcile_scoped(&pool, Some(org.as_str()))
            .await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn backfill_ignores_overflowing_first_character_ids() -> Result<(), Box<dyn std::error::Error>> {
    let pool = pool().await?;
    let _backfill = DEFINITION_BACKFILL_TEST.lock().await;
    let org = format!("backfill-overflow-{}", Uuid::new_v4());
    let project = ProjectScope::new(org.as_str(), Uuid::new_v4());
    let stored = version(&pool, &project).await?;

    let (twin, twin_request, _) = pending_definition(&stored, "Twin native run")?;
    store_interrupted(&pool, &project, &twin, &twin_request, &twin_request).await?;
    let twin_uuid = super::super::ulid_to_uuid(twin.run_id.0);
    let aliased_twin = aliased_id(twin.run_id)?;

    let (damaged, damaged_request, damaged_digest) =
        pending_definition(&stored, "Damaged twin alias")?;
    store_interrupted(
        &pool,
        &project,
        &damaged,
        &damaged_request,
        &damaged_request,
    )
    .await?;
    rename_definition(&pool, &project, damaged.run_id, &aliased_twin).await?;

    let (orphan, orphan_request, orphan_digest) = pending_definition(&stored, "Damaged orphan")?;
    store_interrupted(&pool, &project, &orphan, &orphan_request, &orphan_request).await?;
    let aliased_orphan = aliased_id(orphan.run_id)?;
    rename_definition(&pool, &project, orphan.run_id, &aliased_orphan).await?;

    sqlx::raw_sql(include_str!(
        "../../../../migrations/0120-api-workflow-versions.sql"
    ))
    .execute(&pool)
    .await?;

    let (twin_native, twin_started, _) =
        raw_definition_row(&pool, &project, &twin.run_id.to_string())
            .await?.ok_or("missing run definition row")?;
    assert_eq!(twin_native, Some(twin_uuid));
    assert!(twin_started);

    for (run_id, digest) in [
        (&aliased_twin, &damaged_digest),
        (&aliased_orphan, &orphan_digest),
    ] {
        let (native_id, started, stored_digest) =
            raw_definition_row(&pool, &project, run_id).await?.ok_or("missing run definition row")?;
        assert_eq!(native_id, None);
        assert!(!started);
        assert_eq!(stored_digest.as_deref(), Some(digest.as_slice()));
    }
    assert_eq!(native_run_count(&pool, &project, twin_uuid).await?, 1);
    Ok(())
}
