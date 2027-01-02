use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::error::Error;
use tower::ServiceExt;

const INJECT_FAILURE: &str = "CREATE OR REPLACE FUNCTION fail_dataset_insert() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected insert failure'; END $$";
const PROJECT_ID: &str = "a1000000-0000-4000-8000-000000000011";
const FOREIGN_PROJECT_ID: &str = "a1000000-0000-4000-8000-000000000012";

async fn seed_projects(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS public.projects (id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
    )
    .execute(pool)
    .await?;
    for id in [PROJECT_ID, FOREIGN_PROJECT_ID] {
        sqlx::query(
            "INSERT INTO public.projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Dataset fixture',now(),now()) ON CONFLICT (id) DO NOTHING",
        )
        .bind(id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn request(
    router: &Router,
    method: Method,
    suffix: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(format!("/api/datasets/ds/items{suffix}"))
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("x-scarlett-project", PROJECT_ID)
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let data = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&data)?))
}

async fn request_dataset(
    router: &Router,
    method: Method,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri)
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("x-scarlett-project", PROJECT_ID)
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let data = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&data)?))
}
async fn counts(pool: &PgPool) -> Result<(i32, i64, i64), Box<dyn Error>> {
    let version: i32 = sqlx::query_scalar("SELECT version FROM scarlett_datasets WHERE id='ds'")
        .fetch_one(pool)
        .await?;
    let items: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_dataset_items")
        .fetch_one(pool)
        .await?;
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_dataset_versions")
        .fetch_one(pool)
        .await?;
    Ok((version, items, versions))
}

async fn fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
    mounted_fixture(db, false).await
}

async fn mounted_fixture(
    db: &ReplayDb,
    full_schema: bool,
) -> Result<(Router, PgPool), Box<dyn Error>> {
    mounted_fixture_with_zone(db, full_schema, None).await
}

async fn mounted_fixture_with_zone(
    db: &ReplayDb,
    full_schema: bool,
    timezone: Option<&'static str>,
) -> Result<(Router, PgPool), Box<dyn Error>> {
    let mut storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    if let Some(timezone) = timezone {
        let options = db.url().parse::<sqlx::postgres::PgConnectOptions>()?;
        storage.pool = sqlx::postgres::PgPoolOptions::new()
            .after_connect(move |connection, _| {
                Box::pin(async move {
                    sqlx::query("SELECT set_config('TimeZone', $1, false)")
                        .bind(timezone)
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect_lazy_with(options);
    }
    let pool = storage.pool.clone();
    if full_schema {
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    }
    crate::units::datasets::ensure_schema(&pool)
        .await
        .map_err(std::io::Error::other)?;
    seed_projects(&pool).await?;
    let router = crate::units::test_app(storage);
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('ds','d',0,'local',$1,now(),now())")
        .bind(PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query(INJECT_FAILURE).execute(&pool).await?;
    Ok((router, pool))
}

#[tokio::test]
async fn startup_schema_upgrade_preserves_dataset_data_and_installs_optional_tables()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let (status, added) =
        request(&router, Method::POST, "", json!({"input":{"keep":true}})).await?;
    assert_eq!(status, StatusCode::OK);
    let item_id = added["id"].as_str().ok_or("dataset item ID is missing")?;

    sqlx::raw_sql(
        "DROP TABLE scarlett_dataset_run_jobs; \
         DROP TABLE scarlett_experiment_scorer_jobs; \
         DROP INDEX scarlett_experiment_results_scorer_job_fk_idx",
    )
    .execute(&pool)
    .await?;
    crate::units::datasets::ensure_schema(&pool)
        .await
        .map_err(std::io::Error::other)?;

    let version: i32 = sqlx::query_scalar("SELECT version FROM scarlett_datasets WHERE id='ds'")
        .fetch_one(&pool)
        .await?;
    let preserved: Value = sqlx::query_scalar(
        "SELECT input FROM scarlett_dataset_items WHERE id=$1 AND \"datasetVersion\"=1",
    )
    .bind(item_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(version, 1);
    assert_eq!(preserved, json!({"keep":true}));
    let ready_tables: bool = sqlx::query_scalar(
        "SELECT to_regclass('scarlett_dataset_run_jobs') IS NOT NULL
            AND to_regclass('scarlett_experiment_scorer_jobs') IS NOT NULL
            AND to_regclass('scarlett_experiment_results_scorer_job_fk_idx') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert!(
        ready_tables,
        "startup migration reinstalls managed and scoring tables"
    );
    Ok(())
}

#[tokio::test]
async fn mounted_dataset_projection_preserves_nested_json_nulls() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let created_schema = json!({
        "type":"object",
        "properties":{"some":{"default":null}},
        "freeform":{"created":{"deep":null},"array":[null,{"kept":null}]}
    });
    let created_metadata = json!({"origin":"mounted-test","nested":{"value":null}});
    let (status, created) = request_dataset(
        &router,
        Method::POST,
        "/api/datasets",
        json!({
            "name":"Nested Null Projection",
            "inputSchema":created_schema,
            "metadata":created_metadata
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["inputSchema"], created_schema);
    assert_eq!(created["metadata"], created_metadata);
    for field in ["groundTruthSchema", "requestContextSchema", "scorerIds"] {
        assert!(created.get(field).is_none(), "{field}");
    }
    let dataset_id = created["id"]
        .as_str()
        .ok_or("generated dataset id missing")?;
    let dataset_path = format!("/api/datasets/{dataset_id}");
    let schema = json!({
        "type":"object",
        "properties":{"some":{"default":null}},
        "freeform":{"deep":{"unset":null},"array":[null,{"kept":null}]}
    });
    let metadata = json!({"origin":"mounted-test","nested":{"value":null,"deep":{"kept":null}}});
    let (status, patched) = request_dataset(
        &router,
        Method::PATCH,
        &dataset_path,
        json!({"inputSchema":schema,"metadata":metadata}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["inputSchema"], schema);
    assert_eq!(patched["metadata"], metadata);
    for field in ["groundTruthSchema", "requestContextSchema", "scorerIds"] {
        assert!(patched.get(field).is_none(), "{field}");
    }

    let (status, fetched) =
        request_dataset(&router, Method::GET, &dataset_path, Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["inputSchema"], schema);
    assert_eq!(fetched["metadata"], metadata);
    for field in ["groundTruthSchema", "requestContextSchema", "scorerIds"] {
        assert!(fetched.get(field).is_none(), "{field}");
    }

    let list_request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/datasets")
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("x-scarlett-project", PROJECT_ID)
        .body(Body::empty())?;
    let list_response = router.clone().oneshot(list_request).await?;
    let list_status = list_response.status();
    let listed: Value =
        serde_json::from_slice(&to_bytes(list_response.into_body(), 65_536).await?)?;
    assert_eq!(list_status, StatusCode::OK, "{listed}");
    let listed_dataset = listed["datasets"]
        .as_array()
        .and_then(|datasets| datasets.iter().find(|entry| entry["id"] == dataset_id))
        .ok_or("created dataset missing from list")?;
    assert_eq!(listed_dataset["inputSchema"], schema);
    assert_eq!(listed_dataset["metadata"], metadata);
    for field in ["groundTruthSchema", "requestContextSchema", "scorerIds"] {
        assert!(listed_dataset.get(field).is_none(), "{field}");
    }
    Ok(())
}
#[tokio::test]
async fn mounted_item_operations_hide_storage_ownership() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let input = json!({"nested":null});
    let created = item_request(&router, Method::POST, "", json!({"input":input})).await?;
    let item_path = format!("/{}", created["id"].as_str().ok_or("item ID missing")?);
    assert_wire_item(&created, &input);
    assert_eq!(created.get("externalId"), Some(&Value::Null));
    let batch = item_request(
        &router,
        Method::POST,
        "/batch",
        json!({
            "items":[{"input":"batched","externalId":"external"}]
        }),
    )
    .await?;
    assert_wire_item(&batch["items"][0], &json!("batched"));
    assert_eq!(batch["items"][0]["externalId"], "external");
    let reread = item_request(&router, Method::GET, &item_path, Value::Null).await?;
    assert_wire_item(&reread, &input);
    let revised = json!({"answer":[null, 2]});
    let patched =
        item_request(&router, Method::PATCH, &item_path, json!({"input":revised})).await?;
    assert_wire_item(&patched, &revised);
    let listed = item_request(&router, Method::GET, "", Value::Null).await?;
    let listed = listed["items"].as_array().ok_or("items missing")?;
    for expected in [&patched, &batch["items"][0]] {
        let actual = listed
            .iter()
            .find(|item| item["id"] == expected["id"])
            .ok_or("item missing")?;
        assert_wire_item(actual, &expected["input"]);
    }
    let version = format!("{item_path}/versions/{}", created["datasetVersion"]);
    let snapshot = item_request(&router, Method::GET, &version, Value::Null).await?;
    assert_wire_item(&snapshot, &input);
    let history = item_request(
        &router,
        Method::GET,
        &format!("{item_path}/history"),
        Value::Null,
    )
    .await?;
    assert_wire_item(&history["history"][0], &revised);
    assert_wire_item(&history["history"][1], &input);
    assert!(history["history"][0].get("externalId").is_none());
    assert!(history["history"][1].get("externalId").is_none());
    let owner = sqlx::query_as::<_, (String, String)>(
        r#"SELECT "organizationId","projectId" FROM scarlett_dataset_items WHERE id=$1 AND "validTo" IS NULL"#,
    ).bind(created["id"].as_str()).fetch_one(&pool).await?;
    assert_eq!(owner, ("local".to_owned(), PROJECT_ID.to_owned()));
    Ok(())
}

async fn item_request(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
) -> Result<Value, Box<dyn Error>> {
    let (status, response) = request(router, method, path, body).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    Ok(response)
}

fn assert_wire_item(item: &Value, expected_input: &Value) {
    assert_eq!(&item["input"], expected_input);
    assert!(item.get("organizationId").is_none());
    assert!(item.get("projectId").is_none());
}

#[tokio::test]
async fn mounted_dataset_requests_do_not_create_optional_schema() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    sqlx::raw_sql(
        "DROP TABLE scarlett_dataset_run_jobs; \
         DROP TABLE scarlett_experiment_scorer_jobs; \
         DROP INDEX scarlett_experiment_results_scorer_job_fk_idx",
    )
    .execute(&pool)
    .await?;

    let (status, response) = request(&router, Method::GET, "", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let optional_schema_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('scarlett_dataset_run_jobs') IS NOT NULL
            OR to_regclass('scarlett_experiment_scorer_jobs') IS NOT NULL
            OR to_regclass('scarlett_experiment_results_scorer_job_fk_idx') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert!(
        !optional_schema_exists,
        "request must not install optional dataset schema"
    );
    Ok(())
}

#[tokio::test]
async fn failed_item_or_version_insert_does_not_advance_dataset_version()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    for table in ["scarlett_dataset_items", "scarlett_dataset_versions"] {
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
    sqlx::query("CREATE TRIGGER fail_insert BEFORE INSERT ON scarlett_dataset_versions FOR EACH ROW EXECUTE FUNCTION fail_dataset_insert()").execute(pool).await?;
    let batch = json!({"items":[{"input":2},{"input":3}]});
    assert_eq!(
        request(&router, Method::POST, "/batch", batch.clone()).await?,
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error batch inserting items"})
        )
    );
    assert_eq!(counts(pool).await?, (0, 0, 0));
    sqlx::query("DROP TRIGGER fail_insert ON scarlett_dataset_versions")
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
    sqlx::query("CREATE TRIGGER fail_insert BEFORE INSERT ON scarlett_dataset_versions FOR EACH ROW EXECUTE FUNCTION fail_dataset_insert()").execute(pool).await?;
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
    sqlx::query("DROP TRIGGER fail_insert ON scarlett_dataset_versions")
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
    assert_eq!(counts(pool).await?, (3, 3, 3));
    assert_eq!(
        request(
            &router,
            Method::DELETE,
            "/batch",
            json!({"itemIds":["unknown-item"]})
        )
        .await?,
        (StatusCode::OK, json!({"success":true,"deletedCount":0}))
    );
    assert_eq!(counts(pool).await?, (3, 3, 3));
    Ok(())
}

#[tokio::test]
async fn dataset_listing_clamps_page_size_and_preserves_invalid_query_errors()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let list = |query: &'static str| {
        let router = router.clone();
        async move {
            let request = axum::http::Request::builder()
                .extension(crate::connection_metadata::loopback())
                .uri(format!("/api/datasets?{query}"))
                .header("origin", "http://localhost")
                .header("host", "localhost")
                .header("x-scarlett-project", PROJECT_ID)
                .body(Body::empty())?;
            let response = router.oneshot(request).await?;
            let status = response.status();
            let body: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
            Ok::<_, Box<dyn Error>>((status, body))
        }
    };

    let (status, minimum) = list("perPage=0").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(minimum["pagination"]["perPage"], 0);
    assert_eq!(minimum["pagination"]["total"], 1);
    assert_eq!(minimum["pagination"]["hasMore"], true);
    assert_eq!(minimum["datasets"], json!([]));
    let (status, maximum) = list("perPage=101").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(maximum["pagination"]["perPage"], 100);
    let (status, malformed) = list("perPage=bad").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(malformed["issues"][0]["field"], "perPage");
    Ok(())
}

#[tokio::test]
async fn versioned_item_listing_filters_snapshot_before_search_and_pagination()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let (status, apple) = request(
        &router,
        Method::POST,
        "",
        json!({"input":{"q":"apple"},"groundTruth":{"answer":"fruit"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let apple_id = apple["id"].as_str().ok_or("missing apple item id")?;
    let (status, banana) =
        request(&router, Method::POST, "", json!({"input":{"q":"banana"}})).await?;
    assert_eq!(status, StatusCode::OK);
    let banana_id = banana["id"].as_str().ok_or("missing banana item id")?;
    let (status, _) = request(
        &router,
        Method::PATCH,
        &format!("/{apple_id}"),
        json!({"input":{"q":"pear"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let list = |query: &'static str| {
        let router = router.clone();
        async move {
            let request = axum::http::Request::builder()
                .extension(crate::connection_metadata::loopback())
                .uri(format!("/api/datasets/ds/items?{query}"))
                .header("origin", "http://localhost")
                .header("host", "localhost")
                .header("x-scarlett-project", PROJECT_ID)
                .body(Body::empty())?;
            let response = router.oneshot(request).await?;
            let status = response.status();
            let body: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
            Ok::<_, Box<dyn Error>>((status, body))
        }
    };
    for invalid in ["page=-1", "perPage=-1", "perPage=2.5", "version=bad"] {
        assert_eq!(list(invalid).await?.0, StatusCode::BAD_REQUEST, "{invalid}");
    }
    let (status, empty) = list("version=2&perPage=0").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["items"], json!([]));
    assert_eq!(
        empty["pagination"],
        json!({"total":2,"page":0,"perPage":0,"hasMore":true})
    );
    let (status, at_first_version) = list("version=1&search=APPLE&perPage=1").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(at_first_version["pagination"]["total"], 1);
    assert_eq!(at_first_version["items"][0]["id"], apple_id);
    assert_eq!(at_first_version["items"][0]["input"], json!({"q":"apple"}));

    let (status, at_latest_version) = list("version=3&search=apple").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(at_latest_version["pagination"]["total"], 0);
    assert_eq!(at_latest_version["items"], json!([]));

    let (status, by_ground_truth) = list("version=1&search=FRUIT").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(by_ground_truth["pagination"]["total"], 1);
    assert_eq!(by_ground_truth["items"][0]["input"], json!({"q":"apple"}));
    let (status, deleted) = request(
        &router,
        Method::DELETE,
        "/batch",
        json!({"itemIds":[banana_id]}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["deletedCount"], 1);
    let (status, historical_banana) = list("version=2&search=BANANA").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(historical_banana["pagination"]["total"], 1);
    assert_eq!(historical_banana["items"][0]["id"], banana_id);
    let (status, current_banana) = list("search=banana").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(current_banana["pagination"]["total"], 0);

    let (status, page) = list("version=2&page=1&perPage=1").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["pagination"]["total"], 2);
    assert_eq!(page["pagination"]["hasMore"], false);
    assert_eq!(page["items"].as_array().map(Vec::len), Some(1));
    Ok(())
}

#[tokio::test]
async fn single_and_batch_deletes_preserve_versioned_item_history() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;

    let (status, first) =
        request(&router, Method::POST, "", json!({"input":{"q":"single"}})).await?;
    assert_eq!(status, StatusCode::OK);
    let first_id = first["id"]
        .as_str()
        .ok_or("missing single-delete item id")?;
    sqlx::query("CREATE TRIGGER fail_insert BEFORE INSERT ON scarlett_dataset_versions FOR EACH ROW EXECUTE FUNCTION fail_dataset_insert()")
        .execute(&pool).await?;
    assert_eq!(
        request(
            &router,
            Method::DELETE,
            &format!("/{first_id}"),
            Value::Null
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    assert_eq!(
        request(&router, Method::GET, &format!("/{first_id}"), Value::Null)
            .await?
            .1["input"],
        json!({"q":"single"})
    );
    sqlx::query("DROP TRIGGER fail_insert ON scarlett_dataset_versions")
        .execute(&pool)
        .await?;
    assert_eq!(
        request(
            &router,
            Method::DELETE,
            &format!("/{first_id}"),
            Value::Null
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        request(
            &router,
            Method::GET,
            &format!("/{first_id}/versions/1"),
            Value::Null
        )
        .await?
        .1["input"],
        json!({"q":"single"})
    );
    assert_eq!(
        request(
            &router,
            Method::GET,
            &format!("/{first_id}/versions/2"),
            Value::Null
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );

    let (status, second) =
        request(&router, Method::POST, "", json!({"input":{"q":"batch"}})).await?;
    assert_eq!(status, StatusCode::OK);
    let second_id = second["id"]
        .as_str()
        .ok_or("missing batch-delete item id")?;
    assert_eq!(second["datasetVersion"], 3);
    assert_eq!(
        request(
            &router,
            Method::DELETE,
            "/batch",
            json!({"itemIds":[second_id, 7]})
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(counts(&pool).await?, (3, 3, 3));
    assert_eq!(
        request(&router, Method::GET, &format!("/{second_id}"), Value::Null)
            .await?
            .0,
        StatusCode::OK
    );
    assert_eq!(
        request(
            &router,
            Method::DELETE,
            "/batch",
            json!({"itemIds":[second_id]})
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        request(
            &router,
            Method::GET,
            &format!("/{second_id}/versions/3"),
            Value::Null
        )
        .await?
        .1["input"],
        json!({"q":"batch"})
    );
    assert_eq!(
        request(
            &router,
            Method::GET,
            &format!("/{second_id}/versions/4"),
            Value::Null
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );

    assert_eq!(
        request(
            &router,
            Method::DELETE,
            &format!("/{first_id}"),
            Value::Null
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(
            &router,
            Method::DELETE,
            "/batch",
            json!({"itemIds":[second_id]})
        )
        .await?
        .0,
        StatusCode::OK
    );
    let (status, current) = request(&router, Method::GET, "", Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(current["items"], json!([]));
    let history = request(
        &router,
        Method::GET,
        &format!("/{first_id}/history"),
        Value::Null,
    )
    .await?
    .1;
    assert_eq!(history["history"].as_array().map(Vec::len), Some(2));
    assert_eq!(history["history"][0]["datasetVersion"], 2);
    assert_eq!(history["history"][0]["isDeleted"], true);
    assert_eq!(history["history"][1]["datasetVersion"], 1);
    assert_eq!(history["history"][1]["validTo"], 2);
    let versions_request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/datasets/ds/versions?perPage=10")
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("x-scarlett-project", PROJECT_ID)
        .body(Body::empty())?;
    let versions_response = router.clone().oneshot(versions_request).await?;
    assert_eq!(versions_response.status(), StatusCode::OK);
    let versions: Value =
        serde_json::from_slice(&to_bytes(versions_response.into_body(), 65_536).await?)?;
    assert_eq!(versions["pagination"]["total"], 4);
    assert_eq!(versions["versions"].as_array().map(Vec::len), Some(4));
    assert_eq!(versions["versions"][0]["version"], 4);
    assert_eq!(versions["versions"][3]["version"], 1);
    assert_eq!(counts(&pool).await?, (4, 4, 4));
    let zero_page_request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/datasets/ds/versions?perPage=0")
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("x-scarlett-project", PROJECT_ID)
        .body(Body::empty())?;
    let zero_page_response = router.clone().oneshot(zero_page_request).await?;
    assert_eq!(zero_page_response.status(), StatusCode::OK);
    let zero_page: Value =
        serde_json::from_slice(&to_bytes(zero_page_response.into_body(), 65_536).await?)?;
    assert_eq!(zero_page["versions"], json!([]));
    assert_eq!(
        zero_page["pagination"],
        json!({"total":4,"page":0,"perPage":0,"hasMore":true})
    );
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
            StatusCode::CONFLICT,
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

#[path = "datasets-experiments-tests.rs"]
mod experiments_tests;
#[path = "datasets-managed-tests.rs"]
mod managed_tests;
#[path = "datasets-targeted-run-tests.rs"]
mod targeted_run_tests;
#[path = "datasets-tenancy-tests.rs"]
mod tenancy_tests;

#[tokio::test]
async fn add_item_missing_dataset_is_404_before_body_validation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    // Scope is checked before body parsing: even a malformed body for a
    // missing dataset is a 404, not a 400.
    for invalid in [json!({}), json!({"input":null})] {
        let (status, body) = request_dataset(
            &router,
            Method::POST,
            "/api/datasets/missing-ds/items",
            invalid,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"], "Dataset not found");
    }
    // Authorized malformed requests still get the handler's 400.
    for invalid in [json!({}), json!({"input":null})] {
        let (status, body) =
            request_dataset(&router, Method::POST, "/api/datasets/ds/items", invalid).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "input is required");
    }
    Ok(())
}

#[tokio::test]
async fn batch_add_missing_dataset_is_404_before_body_validation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let (status, body) = request_dataset(
        &router,
        Method::POST,
        "/api/datasets/missing-ds/items/batch",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "Dataset not found");
    // Authorized malformed requests still get the handler's 400.
    let (status, body) = request_dataset(
        &router,
        Method::POST,
        "/api/datasets/ds/items/batch",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "Invalid request body");
    Ok(())
}

#[tokio::test]
async fn cross_project_item_post_malformed_body_is_404_and_does_not_mutate()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('foreign-ds','f',0,'local',$1,now(),now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    // Malformed and well-formed bodies alike are rejected by scope first.
    for (uri, body) in [
        ("/api/datasets/foreign-ds/items", json!({})),
        ("/api/datasets/foreign-ds/items", json!({"input":{"q":1}})),
        ("/api/datasets/foreign-ds/items/batch", json!({})),
        (
            "/api/datasets/foreign-ds/items/batch",
            json!({"items":[{"input":{"q":1}}]}),
        ),
    ] {
        let (status, response) = request_dataset(&router, Method::POST, uri, body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri} {response}");
        assert_eq!(response["error"], "Dataset not found");
    }
    let (version, items): (i32, i64) = sqlx::query_as(
        "SELECT version,(SELECT count(*) FROM scarlett_dataset_items WHERE \"datasetId\"='foreign-ds') FROM scarlett_datasets WHERE id='foreign-ds'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((version, items), (0, 0));
    Ok(())
}

#[tokio::test]
async fn delete_dataset_scoped_miss_is_404_without_leak_and_managed_is_conflict()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let missing = request_dataset(
        &router,
        Method::DELETE,
        "/api/datasets/missing-ds",
        Value::Null,
    )
    .await?;
    assert_eq!(
        missing,
        (StatusCode::NOT_FOUND, json!({"error":"Dataset not found"}))
    );
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('foreign-ds','f',0,'local',$1,now(),now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    // Identical response for a real foreign dataset: no existence leak,
    // and the foreign dataset is not deleted.
    let foreign = request_dataset(
        &router,
        Method::DELETE,
        "/api/datasets/foreign-ds",
        Value::Null,
    )
    .await?;
    assert_eq!(foreign, missing);
    let foreign_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_datasets WHERE id='foreign-ds'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(foreign_count, 1);
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('managed-ds','m',0,'local',$1,now(),now())")
        .bind(PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_experiments(id,name,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"organizationId\",\"projectId\",\"createdAt\",\"startedAt\",\"updatedAt\") VALUES('managed-exp','managed-exp','running',1,0,0,0,'managed-ds',0,'local',$1,now(),now(),now())")
        .bind(PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO scarlett_dataset_run_jobs("experimentId","datasetId","itemId","itemDatasetVersion",input,status,"claimToken","leaseUntil") VALUES('managed-exp','managed-ds','managed-item',0,'{"q":1}','running','token',now()+interval '1 hour')"#)
        .execute(&pool)
        .await?;
    let (status, body) = request_dataset(
        &router,
        Method::DELETE,
        "/api/datasets/managed-ds",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"],
        "Dataset has managed experiments that are still running"
    );
    Ok(())
}

#[tokio::test]
async fn delete_dataset_removes_experiment_results_and_detaches_experiment()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('completed-ds','completed',0,'local',$1,now(),now())")
        .bind(PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_experiments(id,name,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"organizationId\",\"projectId\",\"createdAt\",\"completedAt\",\"updatedAt\") VALUES('completed-exp','completed-exp','completed',1,1,0,0,'completed-ds',0,'local',$1,now(),now(),now())")
        .bind(PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO scarlett_experiment_results(id,"experimentId","itemId",input,output,"startedAt","completedAt","retryCount",attempt,"organizationId","projectId","createdAt") VALUES('completed-result','completed-exp','completed-item','{"question":42}','{"answer":42}',now(),now(),0,0,'local',$1,now())"#)
        .bind(PROJECT_ID)
        .execute(&pool)
        .await?;

    let (status, body) = request_dataset(
        &router,
        Method::DELETE,
        "/api/datasets/completed-ds",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"success":true}));
    let result_count: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM scarlett_experiment_results WHERE id='completed-result'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(result_count, 0);
    let attachment: (String, Option<String>, Option<i32>) = sqlx::query_as(
        r#"SELECT status,"datasetId","datasetVersion" FROM scarlett_experiments WHERE id='completed-exp'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(attachment, ("completed".to_owned(), None, None));
    Ok(())
}

async fn request_project(
    router: &Router,
    method: Method,
    uri: &str,
    body: Value,
    project_id: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri)
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("x-scarlett-project", project_id)
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let data = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&data)?))
}

#[tokio::test]
async fn foreign_dataset_reads_and_patch_match_missing_and_preserve_data()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('foreign-ds','original',0,'local',$1,now(),now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('owned-ds','owned',0,'local',$1,now(),now())")
        .bind(PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_experiments(id,name,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('foreign-exp','foreign-exp','completed',1,0,0,0,'owned-ds',0,'local',$1,now(),now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    for (method, uri, body) in [
        (Method::GET, "/api/datasets/foreign-ds", Value::Null),
        (
            Method::PATCH,
            "/api/datasets/foreign-ds",
            json!({"name":"stolen"}),
        ),
        (Method::GET, "/api/datasets/missing-ds", Value::Null),
        (
            Method::PATCH,
            "/api/datasets/missing-ds",
            json!({"name":"stolen"}),
        ),
    ] {
        let response = request_project(&router, method, uri, body, PROJECT_ID).await?;
        assert_eq!(
            response,
            (StatusCode::NOT_FOUND, json!({"error":"Dataset not found"})),
            "{uri}"
        );
    }
    let (status, body) = request_project(
        &router,
        Method::GET,
        "/api/datasets",
        Value::Null,
        PROJECT_ID,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(2));
    assert!(
        body["datasets"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|row| row["id"] != json!("foreign-ds")))
    );
    for suffix in ["", "/results"] {
        let uri = format!("/api/datasets/owned-ds/experiments/foreign-exp{suffix}");
        let missing_uri = format!("/api/datasets/owned-ds/experiments/missing-exp{suffix}");
        let (foreign, missing) = tokio::try_join!(
            request_project(&router, Method::GET, &uri, Value::Null, PROJECT_ID),
            request_project(&router, Method::GET, &missing_uri, Value::Null, PROJECT_ID,),
        )?;
        for (response, id) in [(foreign, "foreign-exp"), (missing, "missing-exp")] {
            assert_eq!(response, (StatusCode::NOT_FOUND, json!({"error":format!("Experiment not found: {id}")})), "{uri}");
        }
    }
    let name: String =
        sqlx::query_scalar("SELECT name FROM scarlett_datasets WHERE id='foreign-ds'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(name, "original");
    let (status, body) = request_project(
        &router,
        Method::GET,
        "/api/datasets/foreign-ds",
        Value::Null,
        FOREIGN_PROJECT_ID,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], json!("original"));
    Ok(())
}

#[tokio::test]
async fn foreign_item_and_global_experiment_deletes_match_missing_and_preserve_data()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('foreign-ds','original',0,'local',$1,now(),now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"organizationId\",\"projectId\",input,\"createdAt\",\"updatedAt\") VALUES('foreign-item','foreign-ds',1,'local',$1,'{\"q\":1}',now(),now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_experiments(id,name,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('foreign-exp','foreign-exp','completed',1,1,0,0,'foreign-ds',1,'local',$1,now(),now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    for (method, uri, body) in [
        (Method::GET, "/api/datasets/foreign-ds/items", Value::Null),
        (
            Method::GET,
            "/api/datasets/foreign-ds/items/foreign-item",
            Value::Null,
        ),
        (
            Method::DELETE,
            "/api/datasets/foreign-ds/items/foreign-item",
            Value::Null,
        ),
        (
            Method::DELETE,
            "/api/datasets/foreign-ds/items/foreign-item/purge",
            Value::Null,
        ),
        (
            Method::DELETE,
            "/api/datasets/foreign-ds/items/batch",
            json!({"itemIds":["foreign-item"]}),
        ),
        (
            Method::GET,
            "/api/datasets/foreign-ds/items/foreign-item/history",
            Value::Null,
        ),
        (
            Method::GET,
            "/api/datasets/foreign-ds/versions",
            Value::Null,
        ),
        (Method::GET, "/api/experiments/foreign-exp", Value::Null),
        (Method::DELETE, "/api/experiments/foreign-exp", Value::Null),
        (
            Method::DELETE,
            "/api/experiments/foreign-exp?organizationId=other",
            Value::Null,
        ),
        (Method::DELETE, "/api/datasets/foreign-ds", Value::Null),
    ] {
        let foreign =
            request_project(&router, method.clone(), uri, body.clone(), PROJECT_ID).await?;
        let missing_uri = uri
            .replace("foreign-ds", "missing-ds")
            .replace("foreign-item", "missing-item")
            .replace("foreign-exp", "missing-exp");
        let missing =
            request_project(&router, method.clone(), &missing_uri, body, PROJECT_ID).await?;
        assert_eq!(foreign.0, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(missing.0, StatusCode::NOT_FOUND, "{method} {missing_uri}");
        assert_eq!(
            foreign.1["error"].as_str().map(str::to_owned),
            missing.1["error"]
                .as_str()
                .map(|error| error.replace("missing", "foreign")),
            "{method} {uri}"
        );
    }
    let items: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_dataset_items WHERE id='foreign-item'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(items, 1);
    let experiments: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_experiments WHERE id='foreign-exp'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(experiments, 1);
    let datasets: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_datasets WHERE id='foreign-ds'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(datasets, 1);
    let input: Value = sqlx::query_scalar(
        "SELECT input FROM scarlett_dataset_items WHERE id='foreign-item' AND \"datasetVersion\"=1",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(input, json!({"q":1}));
    Ok(())
}
