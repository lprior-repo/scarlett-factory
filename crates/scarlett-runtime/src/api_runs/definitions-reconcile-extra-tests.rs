async fn raw_definition_row(
    pool: &PgPool,
    project: &ProjectScope,
    run_id: &str,
) -> Option<(Option<Uuid>, bool, Option<Vec<u8>>)> {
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
    .unwrap()
}

async fn rename_definition(pool: &PgPool, project: &ProjectScope, from: Ulid, to: &str) {
    sqlx::query(
        "UPDATE public.scarlett_api_run_definitions SET run_id = $4
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(from.to_string())
    .bind(to)
    .execute(pool)
    .await
    .unwrap();
}

async fn age_definition(pool: &PgPool, project: &ProjectScope, run_id: &str, age: &str) {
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
    .await
    .unwrap();
}

#[tokio::test]
async fn malformed_id_between_valid_rows_is_skipped_by_reconciliation() {
    let pool = pool().await;
    let org = format!("reconcile-malformed-{}", Uuid::new_v4());
    let project = ProjectScope::new(org.as_str(), Uuid::new_v4());
    let stored = version(&pool, &project).await;
    let (first, first_request, _) = pending_definition(&stored, "First valid orphan");
    store_pending(&pool, &project, &first, &first_request).await;
    let (malformed, malformed_request, malformed_digest) =
        pending_definition(&stored, "Malformed orphan");
    store_pending(&pool, &project, &malformed, &malformed_request).await;
    let (last, last_request, _) = pending_definition(&stored, "Last valid orphan");
    store_pending(&pool, &project, &last, &last_request).await;
    let malformed_id = "not-a-ulid";
    rename_definition(&pool, &project, malformed.run_id, malformed_id).await;
    age_definition(&pool, &project, &first.run_id.to_string(), "3 hours").await;
    age_definition(&pool, &project, malformed_id, "2 hours").await;
    age_definition(&pool, &project, &last.run_id.to_string(), "90 minutes").await;

    let resolved = super::super::definitions_pg::reconcile_scoped(&pool, Some(org.as_str()))
        .await
        .unwrap();
    assert_eq!(resolved, 2);
    let (native_id, started, digest) = raw_definition_row(&pool, &project, malformed_id)
        .await
        .unwrap();
    assert_eq!(native_id, None);
    assert!(!started);
    assert_eq!(digest.as_deref(), Some(malformed_digest.as_slice()));
    assert!(
        raw_definition_row(&pool, &project, &first.run_id.to_string())
            .await
            .is_none()
    );
    assert!(
        raw_definition_row(&pool, &project, &last.run_id.to_string())
            .await
            .is_none()
    );
    assert_eq!(
        super::super::definitions_pg::reconcile_scoped(&pool, Some(org.as_str()))
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn workflow_backfill_skips_malformed_id_between_valid_rows() {
    let pool = pool().await;
    let org = format!("backfill-malformed-{}", Uuid::new_v4());
    let project = ProjectScope::new(org.as_str(), Uuid::new_v4());
    let stored = version(&pool, &project).await;
    let (first, first_request, _) = pending_definition(&stored, "First valid run");
    store_interrupted(&pool, &project, &first, &first_request, &first_request).await;
    let (malformed, malformed_request, malformed_digest) =
        pending_definition(&stored, "Malformed run");
    store_interrupted(
        &pool,
        &project,
        &malformed,
        &malformed_request,
        &malformed_request,
    )
    .await;
    let (last, last_request, _) = pending_definition(&stored, "Last valid run");
    store_interrupted(&pool, &project, &last, &last_request, &last_request).await;
    let malformed_id = "also-not-a-ulid";
    rename_definition(&pool, &project, malformed.run_id, malformed_id).await;

    sqlx::raw_sql(include_str!(
        "../../../../migrations/0120-api-workflow-versions.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();

    for definition in [&first, &last] {
        let (native_id, started, _) =
            raw_definition_row(&pool, &project, &definition.run_id.to_string())
                .await
                .unwrap();
        assert_eq!(
            native_id,
            Some(super::super::ulid_to_uuid(definition.run_id.0))
        );
        assert!(started);
    }
    let (native_id, started, digest) = raw_definition_row(&pool, &project, malformed_id)
        .await
        .unwrap();
    assert_eq!(native_id, None);
    assert!(!started);
    assert_eq!(digest.as_deref(), Some(malformed_digest.as_slice()));
}
