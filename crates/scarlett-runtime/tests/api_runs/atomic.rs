use crate::support::{TestResult, pool, request, scope};
use chrono::{DateTime, Utc};
use scarlett_runtime::api_runs::{
    ApiRunError, Identity, Parent, delete, get, resolve_optional, set_title, start, ulid_to_uuid,
};
use serde_json::json;
use ulid::Ulid;
use uuid::Uuid;

async fn flow_runs(pool: &sqlx::PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.run")
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn a_failed_start_leaves_no_run_inbox_or_alias_behind() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let mut first = request("one", "One");
    first.alias = Some("nightly".to_owned());
    start(&pool, &scope, first).await?;
    let mut second = request("two", "Two");
    second.alias = Some("nightly".to_owned());
    assert_eq!(
        start(&pool, &scope, second).await,
        Err(ApiRunError::Conflict)
    );
    assert_eq!(flow_runs(&pool).await?, 1);
    let inbox: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox")
        .fetch_one(&pool)
        .await?;
    assert_eq!(inbox, 1);
    let mut missing_parent = request("three", "Three");
    missing_parent.parent = Some(Parent::Ulid(Ulid::new()));
    assert_eq!(
        start(&pool, &scope, missing_parent).await,
        Err(ApiRunError::NotFound)
    );
    assert_eq!(flow_runs(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
async fn retry_completes_a_flow_only_run_without_duplicating_it() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let mut body = request("half-saved", "Recovered");
    body.alias = Some("recovered-alias".to_owned());
    let created = start(&pool, &scope, body.clone()).await?;
    sqlx::query("DELETE FROM public.scarlett_api_runs WHERE run_id = $1")
        .bind(created.id)
        .execute(&pool)
        .await?;
    assert_eq!(flow_runs(&pool).await?, 1);
    assert_eq!(
        get(&pool, &scope, created.id).await,
        Err(ApiRunError::NotFound)
    );

    let recovered = start(&pool, &scope, body).await?;
    assert_eq!(recovered, created);
    assert_eq!(
        resolve_optional(&pool, &scope, "recovered-alias").await?,
        Some(created.id)
    );
    assert_eq!(flow_runs(&pool).await?, 1);
    let metadata: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_runs")
        .fetch_one(&pool)
        .await?;
    let aliases: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_run_alias")
        .fetch_one(&pool)
        .await?;
    assert_eq!((metadata, aliases), (1, 1));
    Ok(())
}

#[tokio::test]
async fn retrying_a_start_after_a_rename_returns_the_run() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let body = request("retry", "Original");
    let created = start(&pool, &scope, body.clone()).await?;
    set_title(&pool, &scope, created.id, "Renamed").await?;
    let again = start(&pool, &scope, body).await?;
    assert_eq!(again.id, created.id);
    assert_eq!(again.title, "Renamed");
    Ok(())
}

#[tokio::test]
async fn retrying_a_child_start_after_its_parent_was_deleted_returns_the_child() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let parent = start(&pool, &scope, request("parent", "Parent")).await?;
    let mut child_body = request("child", "Child");
    child_body.parent = Some(Parent::Ulid(parent.ulid()));
    let child = start(&pool, &scope, child_body.clone()).await?;
    delete(&pool, &scope, parent.id, true).await?;
    assert_eq!(start(&pool, &scope, child_body).await?.id, child.id);
    Ok(())
}

#[tokio::test]
async fn ulid_identities_are_range_checked_not_panicked_on() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let mut zero = request("ignored", "Zero");
    zero.identity = Identity::Ulid(Ulid(0));
    assert_eq!(
        start(&pool, &scope, zero).await,
        Err(ApiRunError::Invalid("ulid"))
    );
    let far = Ulid::from_datetime(
        std::time::SystemTime::now() + std::time::Duration::from_secs(48 * 3600),
    );
    let mut future = request("ignored", "Future");
    future.identity = Identity::Ulid(far);
    assert_eq!(
        start(&pool, &scope, future).await,
        Err(ApiRunError::Invalid("ulid"))
    );
    let near =
        Ulid::from_datetime(std::time::SystemTime::now() + std::time::Duration::from_secs(3600));
    let mut soon = request("ignored", "Soon");
    soon.identity = Identity::Ulid(near);
    assert_eq!(start(&pool, &scope, soon).await?.id, ulid_to_uuid(near));
    assert_eq!(flow_runs(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
async fn titles_are_trimmed_on_start_and_created_at_is_the_stored_flow_time() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let created = start(&pool, &scope, request("t", "  spaced  ")).await?;
    assert_eq!(created.title, "spaced");
    let stored: DateTime<Utc> =
        sqlx::query_scalar("SELECT created_at FROM flow.run WHERE run_id = $1")
            .bind(created.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(created.created_at, stored);
    let again = start(&pool, &scope, request("t", "  spaced  ")).await?;
    assert_eq!(again.created_at, created.created_at);
    assert_eq!(
        created.created_at,
        DateTime::<Utc>::from(created.ulid().datetime())
    );
    Ok(())
}

#[tokio::test]
async fn start_failures_name_their_real_cause() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let mut bulky = request("bulky", "Bulky");
    bulky.context = json!({"blob": "x".repeat(300_000)});
    assert_eq!(
        start(&pool, &scope, bulky).await,
        Err(ApiRunError::Invalid("context"))
    );
    let long_key = request(&"k".repeat(256), "Long key");
    start(&pool, &scope, long_key).await?;
    sqlx::query("UPDATE flow.shard SET accepting = false")
        .execute(&pool)
        .await?;
    assert!(matches!(
        start(&pool, &scope, request("late", "Late")).await,
        Err(ApiRunError::Unavailable(_))
    ));
    Ok(())
}

#[tokio::test]
async fn purging_a_flow_run_removes_its_api_rows_and_frees_the_alias() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let mut body = request("purged", "Purged");
    body.alias = Some("latest".to_owned());
    let created = start(&pool, &scope, body).await?;
    set_title(&pool, &scope, created.id, "Renamed").await?;
    sqlx::query("DELETE FROM flow.run WHERE run_id = $1")
        .bind(created.id)
        .execute(&pool)
        .await?;
    assert_eq!(
        get(&pool, &scope, created.id).await,
        Err(ApiRunError::NotFound)
    );
    assert_eq!(resolve_optional(&pool, &scope, "latest").await?, None);
    for table in [
        "scarlett_api_runs",
        "scarlett_api_run_alias",
        "scarlett_api_run_records",
    ] {
        let rows: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM public.{table}"))
            .fetch_one(&pool)
            .await?;
        assert_eq!(rows, 0, "{table}");
    }
    let mut reuse = request("again", "Again");
    reuse.alias = Some("latest".to_owned());
    start(&pool, &scope, reuse).await?;
    let orphan = sqlx::query(
        "INSERT INTO public.scarlett_api_runs (org, project_id, run_id, request_digest, title)
         VALUES ('acme', 'demo', $1, $2, 'orphan')",
    )
    .bind(Uuid::new_v4())
    .bind(vec![0_u8; 32])
    .execute(&pool)
    .await;
    assert!(orphan.is_err());
    Ok(())
}
