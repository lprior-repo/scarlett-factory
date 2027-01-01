use crate::support::{SOURCE, TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{
    ApiRunError, Deletion, FailureReason, Identity, Run, RunStatus, Scope, archive, delete, get,
    link_parent, list, set_title, settings, start, unarchive, unlink_parent,
};
use scarlett_runtime::flow::owner;
use serde_json::{Value, json};
use sqlx::PgPool;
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
async fn flow_status_maps_to_fabro_status() -> TestResult {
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
    assert!(archived.archived_at.is_some());
    assert_eq!(
        archive(&pool, &scope, run.id).await?.archived_at,
        archived.archived_at
    );
    assert!(
        list(&pool, &scope, &crate::support::first_page(5))
            .await?
            .runs
            .is_empty()
    );
    let restored = unarchive(&pool, &scope, run.id).await?;
    assert_eq!(restored.archived_at, None);
    assert_eq!(restored.lifecycle, RunStatus::Succeeded);
    unarchive(&pool, &scope, run.id).await?;
    let kinds: Vec<String> = records(&pool, run.id)
        .await?
        .into_iter()
        .map(|r| r.1)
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
async fn settings_are_stored_or_typed_absent() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let other = scope_named("other")?;
    let run = make(&pool, &scope, "a").await?;
    assert_eq!(
        settings(&pool, &scope, run.id).await?,
        json!({"retries": 2})
    );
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
