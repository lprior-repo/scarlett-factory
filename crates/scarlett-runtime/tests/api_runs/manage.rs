use crate::support::{SOURCE, TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{
    ApiRunError, Deletion, FailureReason, Identity, Run, RunStatus, Scope, archive, delete,
    delete_with_hooks, get, link_parent, list, set_title, settings, start, ulid_to_uuid,
    unarchive, unlink_parent,
};
use scarlett_runtime::api_runs::blobs::{ArtifactKey, BlobStore, CaptureEntry, CaptureSource, RunScope};
use scarlett_runtime::flow::owner;
use scarlett_runtime::flow::store::runs::Requested;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Duration;
use ulid::Ulid;
use uuid::Uuid;

async fn make(pool: &PgPool, scope: &Scope, key: &str) -> Result<Run, ApiRunError> {
    start(pool, scope, request(key, key)).await
}

async fn finish(pool: &PgPool, run: Uuid, status: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE flow.run SET status = $2, finished_at = now() WHERE run_id = $1")
        .bind(run)
        .bind(status)
        .execute(pool)
        .await?;
    Ok(())
}

async fn records(pool: &PgPool, run: Uuid) -> Result<Vec<(i64, String, Value)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT seq, kind, body FROM public.scarlett_api_run_records WHERE run_id = $1 ORDER BY seq",
    )
    .bind(run)
    .fetch_all(pool)
    .await
}

async fn wait_until_blocked(pool: &PgPool, blocker: i32) -> TestResult {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT 1 FROM pg_stat_activity
                     WHERE datname = current_database() AND pid <> $1
                       AND pg_blocking_pids(pid) && $2::integer[]
                 )",
            )
            .bind(blocker)
            .bind(vec![blocker])
            .fetch_one(pool)
            .await?;
            if blocked {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    Ok(())
}

async fn millis(pool: &PgPool, table: &str, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT floor(extract(epoch FROM created_at) * 1000)::bigint FROM {table} WHERE run_id = $1"
    ))
    .bind(run)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn ulid_time_equals_created_at_to_the_millisecond() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let generated = make(&pool, &scope, "a").await?;
    let expected = i64::try_from(generated.ulid().timestamp_ms())?;
    assert_eq!(millis(&pool, "flow.run", generated.id).await?, expected);
    assert_eq!(
        millis(&pool, "public.scarlett_api_runs", generated.id).await?,
        expected
    );
    assert_eq!(generated.created_at.timestamp_millis(), expected);

    let past = Ulid::from_datetime(
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_123),
    );
    let mut body = request("ignored", "Past");
    body.identity = Identity::Ulid(past);
    let created = start(&pool, &scope, body).await?;
    assert_eq!(
        millis(&pool, "flow.run", created.id).await?,
        1_700_000_000_123
    );
    assert_eq!(created.created_at.timestamp_millis(), 1_700_000_000_123);
    Ok(())
}

#[tokio::test]
async fn flow_status_maps_to_run_api_status() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let cases = [
        ("success", RunStatus::Succeeded),
        ("failed", RunStatus::Failed(FailureReason::WorkflowError)),
        ("cancelled", RunStatus::Failed(FailureReason::Cancelled)),
        ("halted", RunStatus::Failed(FailureReason::Terminated)),
    ];
    for (index, (flow, expected)) in cases.into_iter().enumerate() {
        let run = make(&pool, &scope, &format!("s{index}")).await?;
        assert_eq!(run.lifecycle, RunStatus::Running);
        finish(&pool, run.id, flow).await?;
        assert_eq!(get(&pool, &scope, run.id).await?.lifecycle, expected);
    }
    Ok(())
}

#[tokio::test]
async fn titles_are_trimmed_recorded_and_idempotent() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = make(&pool, &scope, "a").await?;
    let renamed = set_title(&pool, &scope, run.id, "  New name  ").await?;
    assert_eq!(renamed.title, "New name");
    set_title(&pool, &scope, run.id, "New name").await?;
    let log = records(&pool, run.id).await?;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].1, "run.title");
    assert_eq!(
        log[0].2,
        json!({"title": "New name", "previous_title": "a"})
    );
    assert_eq!(
        set_title(&pool, &scope, run.id, "   ").await,
        Err(ApiRunError::Invalid("title"))
    );
    assert_eq!(
        set_title(&pool, &scope, Uuid::new_v4(), "x").await,
        Err(ApiRunError::NotFound)
    );
    let update = sqlx::query("UPDATE public.scarlett_api_run_records SET kind = 'run.title'")
        .execute(&pool)
        .await;
    assert!(update.is_err());
    Ok(())
}

#[tokio::test]
async fn parent_links_are_validated_recorded_and_cycle_free() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let other = scope_named("other")?;
    let a = make(&pool, &scope, "a").await?;
    let b = make(&pool, &scope, "b").await?;
    let c = make(&pool, &scope, "c").await?;

    assert_eq!(
        link_parent(&pool, &scope, b.id, a.id).await?.parent,
        Some(a.id)
    );
    link_parent(&pool, &scope, b.id, a.id).await?;
    link_parent(&pool, &scope, c.id, b.id).await?;
    assert_eq!(records(&pool, b.id).await?.len(), 1);
    assert_eq!(
        records(&pool, b.id).await?[0].2,
        json!({"parent_id": a.id, "previous_parent_id": null})
    );
    assert_eq!(
        link_parent(&pool, &scope, a.id, c.id).await,
        Err(ApiRunError::Cycle)
    );
    assert_eq!(
        link_parent(&pool, &scope, a.id, a.id).await,
        Err(ApiRunError::Invalid("parent"))
    );
    assert_eq!(
        link_parent(&pool, &scope, a.id, Uuid::new_v4()).await,
        Err(ApiRunError::NotFound)
    );
    assert_eq!(
        link_parent(&pool, &other, c.id, a.id).await,
        Err(ApiRunError::NotFound)
    );

    assert_eq!(unlink_parent(&pool, &scope, b.id).await?.parent, None);
    unlink_parent(&pool, &scope, b.id).await?;
    let log = records(&pool, b.id).await?;
    assert_eq!(log.len(), 2);
    assert_eq!(
        log[1].2,
        json!({"parent_id": null, "previous_parent_id": a.id})
    );
    let engine_parent: Option<Uuid> =
        sqlx::query_scalar("SELECT parent_run FROM flow.run WHERE run_id = $1")
            .bind(c.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(engine_parent, None);
    Ok(())
}

fn scope_named(project: &str) -> Result<Scope, ApiRunError> {
    Scope::new("acme", project)
}

#[tokio::test]
async fn racing_opposite_links_leave_exactly_one() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let a = make(&pool, &scope, "a").await?;
    let b = make(&pool, &scope, "b").await?;
    let (first, second) = tokio::join!(
        link_parent(&pool, &scope, a.id, b.id),
        link_parent(&pool, &scope, b.id, a.id)
    );
    let applied = [first.is_ok(), second.is_ok()];
    assert_eq!(applied.iter().filter(|ok| **ok).count(), 1);
    let failure = if first.is_err() { first } else { second };
    assert_eq!(failure, Err(ApiRunError::Cycle));
    Ok(())
}

#[tokio::test]
async fn archive_requires_terminal_and_is_recorded() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let other = scope_named("other")?;
    let run = make(&pool, &scope, "a").await?;
    assert_eq!(
        archive(&pool, &scope, run.id).await,
        Err(ApiRunError::Active)
    );
    assert_eq!(
        unarchive(&pool, &scope, run.id).await,
        Err(ApiRunError::Active)
    );
    finish(&pool, run.id, "success").await?;
    assert_eq!(
        archive(&pool, &other, run.id).await,
        Err(ApiRunError::NotFound)
    );
    let archived = archive(&pool, &scope, run.id).await?;
    assert!(archived.changed);
    assert!(archived.run.archived_at.is_some());
    let archived_again = archive(&pool, &scope, run.id).await?;
    assert!(!archived_again.changed);
    assert_eq!(archived_again.run.archived_at, archived.run.archived_at);
    assert!(
        list(&pool, &scope, &crate::support::first_page(5))
            .await?
            .runs
            .is_empty()
    );
    let restored = unarchive(&pool, &scope, run.id).await?;
    assert!(restored.changed);
    assert_eq!(restored.run.archived_at, None);
    assert_eq!(restored.run.lifecycle, RunStatus::Succeeded);
    assert!(!unarchive(&pool, &scope, run.id).await?.changed);
    let kinds: Vec<String> = records(&pool, run.id)
        .await?
        .into_iter()
        .map(|r| r.1)
        .collect();
    assert_eq!(kinds, ["run.archived", "run.unarchived"]);
    Ok(())
}

#[tokio::test]
async fn concurrent_archive_transitions_have_exactly_one_winner() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = make(&pool, &scope, "concurrent-archive").await?;
    finish(&pool, run.id, "success").await?;
    let (first, second) = tokio::join!(
        archive(&pool, &scope, run.id),
        archive(&pool, &scope, run.id)
    );
    let changed = [first?.changed, second?.changed];
    assert_eq!(changed.iter().filter(|changed| **changed).count(), 1);
    let (first, second) = tokio::join!(
        unarchive(&pool, &scope, run.id),
        unarchive(&pool, &scope, run.id)
    );
    let changed = [first?.changed, second?.changed];
    assert_eq!(changed.iter().filter(|changed| **changed).count(), 1);
    let kinds: Vec<String> = records(&pool, run.id)
        .await?
        .into_iter()
        .map(|record| record.1)
        .collect();
    assert_eq!(kinds, ["run.archived", "run.unarchived"]);
    Ok(())
}

#[tokio::test]
async fn delete_refuses_engine_children_and_active_runs() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let other = scope_named("other")?;
    let mut body = request("p", "Parent");
    body.alias = Some("p-alias".to_owned());
    let parent = start(&pool, &scope, body).await?;
    owner::start_yaml_with_id(
        &pool,
        "demo",
        "engine-child",
        SOURCE,
        json!({}),
        Some(parent.id),
        None,
    )
    .await?;
    assert_eq!(
        delete(&pool, &scope, parent.id, true).await,
        Err(ApiRunError::HasChildren)
    );
    assert_eq!(get(&pool, &scope, parent.id).await?.id, parent.id);

    let solo = make(&pool, &scope, "solo").await?;
    assert_eq!(
        delete(&pool, &scope, solo.id, false).await,
        Err(ApiRunError::Active)
    );
    assert_eq!(
        delete(&pool, &other, solo.id, true).await?,
        Deletion::AlreadyAbsent
    );
    assert_eq!(get(&pool, &scope, solo.id).await?.id, solo.id);
    let native = owner::start_yaml_with_id(
        &pool,
        "demo",
        "native-delete",
        SOURCE,
        json!({}),
        None,
        None,
    )
    .await?;
    assert_eq!(
        delete(&pool, &scope, native, true).await,
        Err(ApiRunError::NotFound)
    );
    assert_eq!(
        delete(&pool, &other, native, true).await?,
        Deletion::AlreadyAbsent
    );
    let native_flow_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE run_id = $1")
            .bind(native)
            .fetch_one(&pool)
            .await?;
    assert_eq!(native_flow_rows, 1);
    set_title(&pool, &scope, solo.id, "renamed").await?;
    assert_eq!(
        delete(&pool, &scope, solo.id, true).await?,
        Deletion::Deleted
    );
    assert_eq!(
        get(&pool, &scope, solo.id).await,
        Err(ApiRunError::NotFound)
    );
    assert_eq!(
        delete(&pool, &scope, solo.id, true).await?,
        Deletion::AlreadyAbsent
    );
    assert!(records(&pool, solo.id).await?.is_empty());
    let flow_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE run_id = $1")
        .bind(solo.id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(flow_rows, 0);
    Ok(())
}

#[tokio::test]
async fn delete_preserves_run_owned_by_another_org() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let ulid = Ulid::new();
    let native = owner::start_yaml_with_id(
        &pool,
        "demo",
        "native-cross-org",
        SOURCE,
        json!({}),
        None,
        Some(Requested {
            run_id: ulid_to_uuid(ulid),
            created_at: chrono::DateTime::<chrono::Utc>::from(ulid.datetime()),
        }),
    )
    .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs
             (org, project_id, run_id, request_digest, title)
         VALUES ('other', 'demo', $1, $2, 'foreign metadata')",
    )
    .bind(native)
    .bind(vec![0_u8; 32])
    .execute(&pool)
    .await?;

    assert_eq!(
        delete(&pool, &scope, native, true).await?,
        Deletion::AlreadyAbsent
    );
    let remaining: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM flow.run WHERE run_id = $1)
               + (SELECT count(*) FROM public.scarlett_api_runs
                  WHERE org = 'other' AND project_id = 'demo' AND run_id = $1)",
    )
    .bind(native)
    .fetch_one(&pool)
    .await?;
    assert_eq!(remaining, 2);
    Ok(())
}

#[tokio::test]
async fn delete_locks_flow_before_api_metadata() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = make(&pool, &scope, "delete-lock-order").await?;
    let mut gate = pool.begin().await?;
    let gate_pid: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM flow.run
         WHERE project_id = $1 AND run_id = $2 FOR UPDATE",
    )
    .bind(scope.project())
    .bind(run.id)
    .fetch_one(&mut *gate)
    .await?;
    let delete_pool = pool.clone();
    let delete_scope = scope.clone();
    let deleting =
        tokio::spawn(async move { delete(&delete_pool, &delete_scope, run.id, true).await });
    let blocked = wait_until_blocked(&pool, gate_pid).await;
    let api_row = if blocked.is_ok() {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT run_id FROM public.scarlett_api_runs
             WHERE org = $1 AND project_id = $2 AND run_id = $3
             FOR UPDATE NOWAIT",
        )
        .bind(scope.org())
        .bind(scope.project())
        .bind(run.id)
        .fetch_optional(&pool)
        .await
    } else {
        Ok(None)
    };
    gate.rollback().await?;
    let deletion = tokio::time::timeout(Duration::from_secs(5), deleting).await???;
    blocked?;
    assert_eq!(api_row?, Some(run.id));
    assert_eq!(deletion, Deletion::Deleted);
    Ok(())
}

#[tokio::test]
async fn delete_with_absent_flow_row_is_absent_and_preserves_metadata() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = make(&pool, &scope, "absent-flow").await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_run_alias (org, project_id, alias, run_id)
         VALUES ('acme', 'demo', 'absent-flow-alias', $1)",
    )
    .bind(run.id)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_run_records (org, project_id, run_id, seq, kind, body)
         VALUES ('acme', 'demo', $1, 1, 'run.started', '{}'::jsonb)",
    )
    .bind(run.id)
    .execute(&pool)
    .await?;
    set_title(&pool, &scope, run.id, "orphaned").await?;
    let records_before: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_run_records WHERE org = 'acme' AND project_id = 'demo' AND run_id = $1")
        .bind(run.id)
        .fetch_one(&pool)
        .await?;
    assert!(records_before >= 1);
    sqlx::query(
        "ALTER TABLE public.scarlett_api_runs
         DROP CONSTRAINT scarlett_api_runs_flow_run_fk",
    )
    .execute(&pool)
    .await?;
    sqlx::query("DELETE FROM flow.run WHERE run_id = $1")
        .bind(run.id)
        .execute(&pool)
        .await?;

    assert_eq!(
        delete(&pool, &scope, run.id, true).await?,
        Deletion::AlreadyAbsent
    );
    for table in [
        "public.scarlett_api_runs",
        "public.scarlett_api_run_alias",
        "public.scarlett_api_run_records",
    ] {
        let remaining: i64 = sqlx::query_scalar(&format!(
            "SELECT count(*) FROM {table} WHERE org = 'acme' AND project_id = 'demo' AND run_id = $1"
        ))
        .bind(run.id)
        .fetch_one(&pool)
        .await?;
        let expected = if table == "public.scarlett_api_run_records" { records_before } else { 1 };
        assert_eq!(remaining, expected);
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_delete_returns_one_deleted_and_one_absent() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = make(&pool, &scope, "concurrent-delete").await?;
    let (first, second) = tokio::join!(
        delete(&pool, &scope, run.id, true),
        delete(&pool, &scope, run.id, true)
    );
    let mut results = [first?, second?];
    results.sort_by_key(|result| match result {
        Deletion::Deleted => 0,
        Deletion::AlreadyAbsent => 1,
        Deletion::Releasing => 2,
    });
    assert_eq!(results, [Deletion::Deleted, Deletion::AlreadyAbsent]);
    Ok(())
}

#[tokio::test]
async fn delete_rolls_back_engine_removal_when_record_cleanup_fails() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = make(&pool, &scope, "atomic-delete").await?;
    sqlx::query(
        "CREATE FUNCTION public.scarlett_api_runs_reject_delete()
         RETURNS trigger LANGUAGE plpgsql
         AS 'BEGIN RAISE EXCEPTION ''record cleanup failed''; END;'",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER scarlett_api_runs_reject_delete
         BEFORE DELETE ON public.scarlett_api_runs
         FOR EACH ROW EXECUTE FUNCTION public.scarlett_api_runs_reject_delete()",
    )
    .execute(&pool)
    .await?;
    assert!(matches!(
        delete(&pool, &scope, run.id, true).await,
        Err(ApiRunError::Database(_))
    ));
    assert_eq!(get(&pool, &scope, run.id).await?.id, run.id);
    let flow_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE run_id = $1")
        .bind(run.id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(flow_rows, 1);
    sqlx::query("DROP TRIGGER scarlett_api_runs_reject_delete ON public.scarlett_api_runs")
        .execute(&pool)
        .await?;
    assert_eq!(
        delete(&pool, &scope, run.id, true).await?,
        Deletion::Deleted
    );
    assert_eq!(get(&pool, &scope, run.id).await, Err(ApiRunError::NotFound));
    Ok(())
}

#[tokio::test]
async fn delete_removes_run_artifacts_and_blob_content() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = make(&pool, &scope, "delete-artifacts").await?;
    let store = BlobStore::new(pool.clone());
    let run_scope = RunScope::new(scope.org(), scope.project(), run.id);
    let bytes = b"artifact";
    let hash = store.write(run_scope, bytes).await?;
    assert!(store.put_capture(run_scope, &hash, bytes).await?);
    store
        .record_capture(
            run_scope,
            &CaptureEntry {
                run_id: run.id,
                stage_id: "verify".to_owned(),
                retry: 1,
                relative_path: "out.txt".to_owned(),
                hash: hash.clone(),
                size: u64::try_from(bytes.len())?,
                source: CaptureSource::Blob,
            },
        )
        .await?;
    store
        .put_historical(
            run_scope,
            &ArtifactKey {
                stage_id: "verify".to_owned(),
                retry: 1,
                relative_path: "old.txt".to_owned(),
            },
            b"old",
        )
        .await?;
    assert_eq!(
        delete_with_hooks(&pool, &scope, run.id, true, &[]).await?,
        Deletion::Deleted
    );
    for table in [
        "public.scarlett_api_blob_owners",
        "public.scarlett_api_artifact_captures",
        "public.scarlett_api_blob_captures",
        "public.scarlett_api_artifact_objects",
    ] {
        let remaining: i64 = sqlx::query_scalar(&format!(
            "SELECT count(*) FROM {table} WHERE org = $1 AND project_id = $2 AND run_id = $3"
        ))
        .bind(scope.org())
        .bind(scope.project())
        .bind(run.id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(remaining, 0, "{table}");
    }
    let tombstones: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_api_artifact_deleted_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tombstones, 1);
    let content: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_blobs WHERE hash = $1")
            .bind(hash.as_str())
            .fetch_one(&pool)
            .await?;
    assert_eq!(content, 0);
    Ok(())
}

#[tokio::test]
async fn deleting_a_parent_keeps_api_children_linked() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let parent = make(&pool, &scope, "p").await?;
    let child = make(&pool, &scope, "c").await?;
    link_parent(&pool, &scope, child.id, parent.id).await?;
    assert_eq!(
        delete(&pool, &scope, parent.id, true).await?,
        Deletion::Deleted
    );
    assert_eq!(get(&pool, &scope, child.id).await?.parent, Some(parent.id));
    Ok(())
}

#[tokio::test]
async fn settings_are_returned_for_every_existing_run() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let other = scope_named("other")?;
    let run = make(&pool, &scope, "a").await?;
    assert_eq!(
        settings(&pool, &scope, run.id).await?,
        json!({"retries": 2})
    );
    sqlx::query("UPDATE public.scarlett_api_runs SET settings = '{}'::jsonb WHERE run_id = $1")
        .bind(run.id)
        .execute(&pool)
        .await?;
    assert_eq!(settings(&pool, &scope, run.id).await?, json!({}));
    assert_eq!(
        settings(&pool, &other, run.id).await,
        Err(ApiRunError::NotFound)
    );
    assert_eq!(
        settings(&pool, &scope, Uuid::new_v4()).await,
        Err(ApiRunError::NotFound)
    );
    let native =
        owner::start_yaml_with_id(&pool, "demo", "native", SOURCE, json!({}), None, None).await?;
    assert_eq!(
        settings(&pool, &scope, native).await,
        Err(ApiRunError::NotFound)
    );
    assert_eq!(get(&pool, &scope, native).await, Err(ApiRunError::NotFound));
    Ok(())
}
