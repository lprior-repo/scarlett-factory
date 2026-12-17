use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::{error::Error, sync::Arc};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const INJECT_FAILURE: &str = "CREATE OR REPLACE FUNCTION fail_dataset_insert() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected insert failure'; END $$";

async fn request(
    router: &Router,
    method: Method,
    suffix: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(format!("/api/datasets/ds/items{suffix}"))
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let data = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&data)?))
}

async fn counts(pool: &PgPool) -> Result<(i32, i64, i64), Box<dyn Error>> {
    let version: i32 = sqlx::query_scalar("SELECT version FROM mastra_datasets WHERE id='ds'")
        .fetch_one(pool)
        .await?;
    let items: i64 = sqlx::query_scalar("SELECT count(*) FROM mastra_dataset_items")
        .fetch_one(pool)
        .await?;
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM mastra_dataset_versions")
        .fetch_one(pool)
        .await?;
    Ok((version, items, versions))
}

async fn fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
    mounted_fixture(db, false).await
}

async fn mounted_fixture(db: &ReplayDb, full_schema: bool) -> Result<(Router, PgPool), Box<dyn Error>> {
    mounted_fixture_with_zone(db, full_schema, None).await
}

async fn mounted_fixture_with_zone(
    db: &ReplayDb,
    full_schema: bool,
    timezone: Option<&'static str>,
) -> Result<(Router, PgPool), Box<dyn Error>> {
    let mut storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    if let Some(timezone) = timezone {
        let options = db.url().parse::<sqlx::postgres::PgConnectOptions>()?;
        storage.pool = sqlx::postgres::PgPoolOptions::new()
            .after_connect(move |connection, _| Box::pin(async move {
                sqlx::query("SELECT set_config('TimeZone', $1, false)")
                    .bind(timezone).execute(connection).await?;
                Ok(())
            }))
            .connect_lazy_with(options);
    }
    let pool = storage.pool.clone();
    if full_schema {
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    }
    let (_stop, shutdown) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), shutdown);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    ready(&pool).await?;
    sqlx::query("INSERT INTO mastra_datasets(id,name,version,\"createdAt\",\"updatedAt\") VALUES('ds','d',0,now(),now())")
        .execute(&pool)
        .await?;
    sqlx::query(INJECT_FAILURE).execute(&pool).await?;
    Ok((router, pool))
}

#[tokio::test]
async fn concurrent_cold_dataset_requests_initialize_all_tables() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    let (_stop, shutdown) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), shutdown);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    let admission = |router: Router| async move {
        let request = axum::http::Request::builder()
            .uri("/api/datasets")
            .header("host", "localhost")
            .body(Body::empty())?;
        let response = router.oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let body: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(body["datasets"], json!([]));
        Ok::<(), Box<dyn Error>>(())
    };
    tokio::try_join!(
        admission(router.clone()),
        admission(router.clone()),
        admission(router)
    )?;
    let tables: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_tables WHERE schemaname = current_schema() AND tablename IN ('mastra_datasets','mastra_dataset_items','mastra_dataset_versions','mastra_experiments','mastra_experiment_results')").fetch_one(&pool).await?;
    assert_eq!(tables, 5);
    Ok(())
}
#[tokio::test]
async fn failed_item_or_version_insert_does_not_advance_dataset_version()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    for table in ["mastra_dataset_items", "mastra_dataset_versions"] {
        sqlx::query(&format!(
            "CREATE TRIGGER fail_insert BEFORE INSERT ON {table} FOR EACH ROW EXECUTE FUNCTION fail_dataset_insert()"
        ))
        .execute(pool)
        .await?;
        assert_eq!(
            request(&router, Method::POST, "", json!({"input":{"q":"a"}})).await?,
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error adding item to dataset"})
            ),
            "{table}"
        );
        assert_eq!(
            counts(pool).await?,
            (0, 0, 0),
            "{table} failure must roll back"
        );
        sqlx::query(&format!("DROP TRIGGER fail_insert ON {table}"))
            .execute(pool)
            .await?;
    }

    let (status, added) = request(&router, Method::POST, "", json!({"input":{"q":"a"}})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(added["datasetId"], "ds");
    assert_eq!(added["datasetVersion"], 1);
    assert_eq!(added["input"], json!({"q":"a"}));
    assert_eq!(counts(pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn failed_batch_insert_preserves_existing_dataset_version_and_items()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    assert_eq!(
        request(
            &router,
            Method::POST,
            "/batch",
            json!({"items":[{"input":2},{}]})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"input is required"})
        )
    );
    assert_eq!(counts(pool).await?, (0, 0, 0));
    sqlx::query("CREATE TRIGGER fail_insert BEFORE INSERT ON mastra_dataset_versions FOR EACH ROW EXECUTE FUNCTION fail_dataset_insert()").execute(pool).await?;
    let batch = json!({"items":[{"input":2},{"input":3}]});
    assert_eq!(
        request(&router, Method::POST, "/batch", batch.clone()).await?,
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error batch inserting items"})
        )
    );
    assert_eq!(counts(pool).await?, (0, 0, 0));
    sqlx::query("DROP TRIGGER fail_insert ON mastra_dataset_versions")
        .execute(pool)
        .await?;
    let (status, batch) = request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(batch["count"], 2);
    assert_eq!(batch["items"][0]["input"], 2);
    assert_eq!(batch["items"][1]["input"], 3);
    assert_eq!(counts(pool).await?, (1, 2, 1));
    Ok(())
}

#[tokio::test]
async fn failed_batch_delete_preserves_current_item_and_history() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    let (status, added) = request(&router, Method::POST, "", json!({"input":{"q":"a"}})).await?;
    assert_eq!(status, StatusCode::OK);
    let item = added["id"].as_str().ok_or("no inserted ID")?;
    let (status, patched) = request(
        &router,
        Method::PATCH,
        &format!("/{item}"),
        json!({"input":{"q":"b"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(patched["input"], json!({"q":"b"}));
    assert_eq!(patched["datasetVersion"], 2);
    assert_eq!(
        request(&router, Method::PATCH, "/missing", json!({"input":1}))
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(counts(pool).await?, (2, 2, 2));
    sqlx::query("CREATE TRIGGER fail_insert BEFORE INSERT ON mastra_dataset_versions FOR EACH ROW EXECUTE FUNCTION fail_dataset_insert()").execute(pool).await?;
    let removal = json!({"itemIds":[item]});
    assert_eq!(
        request(&router, Method::DELETE, "/batch", removal.clone()).await?,
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error bulk deleting items"})
        )
    );
    assert_eq!(
        request(&router, Method::GET, &format!("/{item}"), Value::Null)
            .await?
            .1["input"],
        json!({"q":"b"})
    );
    assert_eq!(counts(pool).await?, (2, 2, 2));
    sqlx::query("DROP TRIGGER fail_insert ON mastra_dataset_versions")
        .execute(pool)
        .await?;
    assert_eq!(
        request(&router, Method::DELETE, "/batch", removal).await?,
        (StatusCode::OK, json!({"success":true,"deletedCount":1}))
    );
    assert_eq!(
        request(&router, Method::GET, &format!("/{item}"), Value::Null)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(counts(pool).await?, (3, 2, 3));
    Ok(())
}

#[tokio::test]
async fn purged_item_cannot_be_restored_by_patch() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let (status, first) = request(
        &router,
        Method::POST,
        "",
        json!({"input":{"sentinel":"original-secret"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    let id = first["id"].as_str().ok_or("missing item id")?;
    let item = format!("/{id}");
    let (status, second) = request(
        &router,
        Method::PATCH,
        &item,
        json!({"input":{"sentinel":"edited-secret"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["datasetVersion"], 2);
    let (status, purged) = request(
        &router,
        Method::DELETE,
        &format!("{item}/purge"),
        Value::Null,
    )
    .await?;
    assert_eq!((status, purged), (StatusCode::OK, json!({"success":true})));
    let restore =
        json!({"input":{"sentinel":"restored-secret"},"metadata":{"note":"restored-secret"}});
    assert_eq!(
        request(&router, Method::PATCH, &item, restore).await?,
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":format!("Purged dataset item cannot be updated: {id}")}),
        )
    );
    assert_eq!(counts(&pool).await?, (2, 2, 2));
    for path in [
        &item,
        &format!("{item}/versions/1"),
        &format!("{item}/versions/2"),
        &format!("{item}/history"),
    ] {
        let (status, row) = request(&router, Method::GET, path, Value::Null).await?;
        assert_eq!(status, StatusCode::OK, "{row}");
        assert!(!row.to_string().contains("secret"), "{row}");
    }
    Ok(())
}

#[path = "factory-mastra-api-datasets-experiments-tests.rs"]
mod experiments_tests;
#[path = "factory-mastra-api-datasets-targeted-run-tests.rs"]
mod targeted_run_tests;
#[path = "factory-mastra-api-datasets-managed-tests.rs"]
mod managed_tests;
