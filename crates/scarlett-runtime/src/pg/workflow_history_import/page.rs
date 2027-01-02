use super::*;
use std::num::NonZeroU32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowHistoryImportPage {
    Complete,
    Progress { retired: NonZeroU32 },
    Skipped { count: NonZeroU32 },
}

pub async fn import_workflow_history_v1_page(
    pool: &PgPool,
    limit: NonZeroU32,
) -> Result<WorkflowHistoryImportPage, WorkflowHistoryImportError> {
    if limit.get() > MAX_IMPORT_PAGE {
        return Err(WorkflowHistoryImportError::PageLimit {
            requested: limit.get(),
            maximum: MAX_IMPORT_PAGE,
        });
    }
    let mut tx = pool.begin().await?;
    configure_import_transaction(&mut tx).await?;
    ensure_retired_table(&mut tx).await?;
    workflow_legacy_project::install_in(&mut tx).await?;
    if !source_table_exists(&mut tx).await? {
        tx.commit().await?;
        return Ok(WorkflowHistoryImportPage::Complete);
    }
    sqlx::query("LOCK TABLE public.scarlett_workflow_snapshot IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    ensure_supported_source_columns(&mut tx).await?;
    let keys = source_v1_keys(&mut tx, limit.get()).await?;
    if keys.is_empty() {
        tx.commit().await?;
        return Ok(WorkflowHistoryImportPage::Complete);
    }
    let mut retired = 0u32;
    let mut skipped = 0u32;
    for (workflow_name, run_id, was_retired) in keys {
        sqlx::query("SAVEPOINT workflow_history_row")
            .execute(&mut *tx)
            .await?;
        let result =
            import_page_row(&mut tx, workflow_name.clone(), run_id.clone(), was_retired).await;
        match result {
            Ok(
                WorkflowHistoryImportOutcome::Imported { .. }
                | WorkflowHistoryImportOutcome::AlreadyImported
                | WorkflowHistoryImportOutcome::NativeWon,
            ) => {
                sqlx::query("RELEASE SAVEPOINT workflow_history_row")
                    .execute(&mut *tx)
                    .await?;
                retired = retired.saturating_add(1);
            }
            Ok(outcome) => {
                rollback_row(&mut tx).await?;
                skipped = skipped.saturating_add(1);
                let reason = match outcome {
                    WorkflowHistoryImportOutcome::ActiveOwner => "active owner",
                    WorkflowHistoryImportOutcome::OlderWinnerBlockedBySharedState => {
                        "shared native state"
                    }
                    WorkflowHistoryImportOutcome::ProjectUnresolved => "project unresolved",
                    WorkflowHistoryImportOutcome::ProjectConflict => "project conflict",
                    WorkflowHistoryImportOutcome::NoOlderSnapshot => "source row missing",
                    _ => "import skipped",
                };
                record_import_skip(&mut tx, workflow_name.as_deref(), run_id.as_deref(), reason)
                    .await?;
            }
            Err(WorkflowHistoryImportError::Database(error)) if abort_whole_page(&error) => {
                return Err(error.into());
            }
            Err(WorkflowHistoryImportError::Database(error)) => {
                rollback_row(&mut tx).await?;
                skipped = skipped.saturating_add(1);
                let reason = error
                    .as_database_error()
                    .and_then(|database| database.code())
                    .map_or_else(
                        || "row database error".to_owned(),
                        |code| format!("row database error {code}"),
                    );
                record_import_skip(
                    &mut tx,
                    workflow_name.as_deref(),
                    run_id.as_deref(),
                    &reason,
                )
                .await?;
            }
            Err(error @ WorkflowHistoryImportError::RetiredKeyReappeared { .. }) => {
                return Err(error);
            }
            Err(error) => {
                rollback_row(&mut tx).await?;
                skipped = skipped.saturating_add(1);
                record_import_skip(
                    &mut tx,
                    workflow_name.as_deref(),
                    run_id.as_deref(),
                    &error.to_string(),
                )
                .await?;
            }
        }
    }
    if retired == 0 && skipped > 0 {
        let count = NonZeroU32::new(skipped).ok_or(WorkflowHistoryImportError::EntryLimit)?;
        tx.commit().await?;
        return Ok(WorkflowHistoryImportPage::Skipped { count });
    }
    if retired == 0 {
        tx.commit().await?;
        return Ok(WorkflowHistoryImportPage::Complete);
    }
    let retired = NonZeroU32::new(retired).ok_or(WorkflowHistoryImportError::EntryLimit)?;
    tx.commit().await?;
    Ok(WorkflowHistoryImportPage::Progress { retired })
}

fn abort_whole_page(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database) => database.code().is_some_and(|code| {
            code.starts_with("08") || matches!(code.as_ref(), "40001" | "40P01" | "55P03")
        }),
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::Protocol(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        _ => false,
    }
}

async fn rollback_row(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::query("ROLLBACK TO SAVEPOINT workflow_history_row")
        .execute(&mut **tx)
        .await?;
    sqlx::query("RELEASE SAVEPOINT workflow_history_row")
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn import_page_row(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: Option<String>,
    run_id: Option<String>,
    was_retired: bool,
) -> Result<WorkflowHistoryImportOutcome, WorkflowHistoryImportError> {
    let workflow_name = workflow_name.filter(|name| !name.is_empty()).ok_or(
        WorkflowHistoryImportError::UnrepresentableRunKey {
            workflow_name: "<null>".to_owned(),
            run_id: run_id.clone().unwrap_or_else(|| "<null>".to_owned()),
        },
    )?;
    let run_id = run_id.filter(|id| !id.is_empty()).ok_or(
        WorkflowHistoryImportError::UnrepresentableRunKey {
            workflow_name: workflow_name.clone(),
            run_id: "<null>".to_owned(),
        },
    )?;
    if was_retired {
        return Err(WorkflowHistoryImportError::RetiredKeyReappeared {
            workflow_name,
            run_id,
        });
    }
    if source_key_row_count(tx, &workflow_name, &run_id).await? != 1 {
        return Err(WorkflowHistoryImportError::AmbiguousRunKey {
            workflow_name,
            run_id,
        });
    }
    import_one_in_transaction(tx, "public", &workflow_name, &run_id, true).await
}

async fn record_import_skip(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: Option<&str>,
    run_id: Option<&str>,
    reason: &str,
) -> Result<(), sqlx::Error> {
    let (Some(workflow_name), Some(run_id)) = (workflow_name, run_id) else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_v1_retired \
         (source_schema, workflow_name, run_id, source_row, snapshot_text, imported, source_retired, skip_reason) \
         SELECT 'public', s.workflow_name, s.run_id, jsonb_agg(to_jsonb(s)), \
                string_agg(s.snapshot::text, E'\\n'), false, false, $3 \
         FROM public.scarlett_workflow_snapshot s \
         WHERE s.workflow_name IS NOT DISTINCT FROM $1 AND s.run_id IS NOT DISTINCT FROM $2 \
         GROUP BY s.workflow_name, s.run_id \
         ON CONFLICT (source_schema, workflow_name, run_id) DO UPDATE \
         SET source_row = EXCLUDED.source_row, snapshot_text = EXCLUDED.snapshot_text, \
             imported = false, source_retired = false, skip_reason = EXCLUDED.skip_reason, \
             retired_at = clock_timestamp()",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn retry_unresolved_imports(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.scarlett_workflow_v1_retired SET skip_reason = NULL \
         WHERE skip_reason = 'project unresolved'",
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn skipped_import_count(pool: &PgPool) -> Result<u64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*)::bigint FROM public.scarlett_workflow_v1_retired WHERE skip_reason IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    .map(|count: i64| count.max(0) as u64)
}

async fn source_table_exists(tx: &mut Transaction<'_, Postgres>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass('public.scarlett_workflow_snapshot') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await
}

async fn ensure_supported_source_columns(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), WorkflowHistoryImportError> {
    let columns: (bool, bool, bool, bool) = sqlx::query_as(
        "SELECT COALESCE(bool_or(column_name = 'workflow_name'), false), \
         COALESCE(bool_or(column_name = 'run_id'), false), \
         COALESCE(bool_or(column_name = 'snapshot'), false), \
         COALESCE(bool_or(column_name = 'createdAt'), false) \
         FROM information_schema.columns WHERE table_schema = 'public' \
         AND table_name = 'scarlett_workflow_snapshot'",
    )
    .fetch_one(&mut **tx)
    .await?;
    if !(columns.0 && columns.1 && columns.2 && columns.3) {
        return Err(WorkflowHistoryImportError::InvalidSnapshot);
    }
    Ok(())
}

async fn source_v1_keys(
    tx: &mut Transaction<'_, Postgres>,
    limit: u32,
) -> Result<Vec<(Option<String>, Option<String>, bool)>, sqlx::Error> {
    let query = format!(
        "SELECT s.workflow_name, s.run_id, EXISTS (SELECT 1 FROM public.scarlett_workflow_v1_retired r \
             WHERE r.source_schema = 'public' \
               AND r.workflow_name IS NOT DISTINCT FROM s.workflow_name \
               AND r.run_id IS NOT DISTINCT FROM s.run_id AND r.source_retired) \
         FROM public.scarlett_workflow_snapshot s WHERE {OLDER_SOURCE_PREDICATE} \
           AND NULLIF(s.workflow_name, '') IS NOT NULL AND NULLIF(s.run_id, '') IS NOT NULL \
           AND NOT EXISTS (SELECT 1 FROM public.scarlett_workflow_v1_retired r \
               WHERE r.source_schema = 'public' \
                 AND r.workflow_name IS NOT DISTINCT FROM s.workflow_name \
                 AND r.run_id IS NOT DISTINCT FROM s.run_id AND r.skip_reason IS NOT NULL) \
         ORDER BY s.workflow_name NULLS FIRST, s.run_id NULLS FIRST LIMIT $2"
    );
    sqlx::query_as(&query)
        .bind(LIVE_SNAPSHOT_WORKFLOWS)
        .bind(i64::from(limit))
        .fetch_all(&mut **tx)
        .await
}

async fn source_key_row_count(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*)::bigint FROM public.scarlett_workflow_snapshot \
         WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_name)
    .bind(run_id)
    .fetch_one(&mut **tx)
    .await
}
