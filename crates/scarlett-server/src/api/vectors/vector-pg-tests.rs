use std::error::Error;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::sync::{Notify, watch};
use tokio::time::timeout;
use tower::ServiceExt as _;

use crate::units::{
    DispatchRuntime, Original,
    vector_pg::{VectorPgConfig, VectorPgStore},
};
use scarlett_runtime::embed::semantic_index::{LocalEmbedderIdentity, SemanticIndexRequest};

#[path = "chunk_retrieval_tests.rs"]
mod chunk_retrieval_tests;
#[path = "graph_query_tests.rs"]
mod graph_query_tests;
const REQUEST_LIMIT: Duration = Duration::from_secs(10);
const STORE_NAME: &str = "factory-vectors";
const PROJECT_A: &str = "a1000000-0000-4000-8000-000000000001";
const PROJECT_B: &str = "b1000000-0000-4000-8000-000000000002";

fn staged_prefix() -> Result<PathBuf, Box<dyn Error>> {
    let prefix = std::env::var_os("SCARLETT_PGVECTOR_TEST_PREFIX")
        .map(PathBuf::from)
        .ok_or("SCARLETT_PGVECTOR_TEST_PREFIX must name a disposable PostgreSQL/pgvector prefix")?;
    for required in [
        "bin/initdb",
        "bin/pg_ctl",
        "share/postgresql/extension/vector.control",
        "lib/postgresql/vector.so",
    ] {
        if !prefix.join(required).exists() {
            return Err(format!(
                "staged pgvector prefix incomplete: {} missing at {}",
                required,
                prefix.display()
            )
            .into());
        }
    }
    Ok(prefix)
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Response, Box<dyn Error>> {
    request_project(router, method, path, PROJECT_A, body).await
}

async fn request_project(
    router: &Router,
    method: Method,
    path: &str,
    project: &str,
    body: Option<Value>,
) -> Result<Response, Box<dyn Error>> {
    let builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", project);
    let request = match body {
        Some(value) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))?,
        None => builder.body(Body::empty())?,
    };
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

async fn json_body(response: Response, expected: StatusCode) -> Result<Value, Box<dyn Error>> {
    let status = response.status();
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    Ok(serde_json::from_slice(&bytes)?)
}

fn vector_config() -> VectorPgConfig {
    VectorPgConfig::from_env(|key| match key {
        "SCARLETT_VECTOR_STORE_NAME" => Some(STORE_NAME.to_owned()),
        "SCARLETT_VECTOR_SCHEMA" => Some("owned_vectors".to_owned()),
        _ => None,
    })
    .expect("valid named vector config")
    .expect("configured vector store")
}

async fn database(with_extension: bool) -> Result<(ReplayDb, PgPool), Box<dyn Error>> {
    let tools = if with_extension {
        let prefix = staged_prefix()?;
        ToolPaths::new(prefix.join("bin/initdb"), prefix.join("bin/pg_ctl"))
    } else {
        ToolPaths::from_path()?
    };
    let db = ReplayDb::start(tools).await?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&db.url())
        .await?;
    if with_extension {
        sqlx::query("CREATE SCHEMA vector_ops")
            .execute(&pool)
            .await?;
        sqlx::query("CREATE EXTENSION vector SCHEMA vector_ops")
            .execute(&pool)
            .await?;
    }
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    for project in [PROJECT_A, PROJECT_B] {
        sqlx::query(
            "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Vector fixture', now(), now())",
        )
        .bind(project)
        .execute(&pool)
        .await?;
    }
    Ok((db, pool))
}

async fn mounted(
    db: &ReplayDb,
    pool: &PgPool,
    config: Option<VectorPgConfig>,
) -> Result<Router, Box<dyn Error>> {
    mounted_mode(db, pool, config, false).await
}

async fn mounted_http(
    db: &ReplayDb,
    pool: &PgPool,
    config: Option<VectorPgConfig>,
) -> Result<Router, Box<dyn Error>> {
    mounted_mode(db, pool, config, true).await
}

async fn mounted_mode(
    db: &ReplayDb,
    pool: &PgPool,
    config: Option<VectorPgConfig>,
    http_projects: bool,
) -> Result<Router, Box<dyn Error>> {
    let mut storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    if let Some(config) = config {
        let store = if http_projects {
            VectorPgStore::open_http(pool.clone(), config).await
        } else {
            VectorPgStore::open(pool.clone(), config).await
        };
        storage.vector_store = Some(Arc::new(
            store.map_err(|error| std::io::Error::other(error.message))?,
        ));
    }
    let (_shutdown, shutdown_rx) = watch::channel(false);
    Ok(crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        Original::Disabled,
        DispatchRuntime::new(pool.clone(), shutdown_rx),
    ))
}

async fn build_router(with_store: bool) -> Result<(Router, ReplayDb), Box<dyn Error>> {
    let (db, pool) = database(with_store).await?;
    let router = mounted(&db, &pool, with_store.then(vector_config)).await?;
    Ok((router, db))
}

async fn post(
    router: &Router,
    path: &str,
    body: Value,
    status: StatusCode,
) -> Result<Value, Box<dyn Error>> {
    let path = format!("/api/vector/{STORE_NAME}/{path}");
    json_body(
        request(router, Method::POST, &path, Some(body)).await?,
        status,
    )
    .await
}

async fn describe(
    router: &Router,
    index: &str,
    status: StatusCode,
) -> Result<Value, Box<dyn Error>> {
    describe_as(router, index, PROJECT_A, status).await
}

async fn describe_as(
    router: &Router,
    index: &str,
    project: &str,
    status: StatusCode,
) -> Result<Value, Box<dyn Error>> {
    let path = format!("/api/vector/{STORE_NAME}/indexes/{index}");
    json_body(
        request_project(router, Method::GET, &path, project, None).await?,
        status,
    )
    .await
}

async fn post_as(
    router: &Router,
    path: &str,
    project: &str,
    body: Value,
    status: StatusCode,
) -> Result<Value, Box<dyn Error>> {
    let path = format!("/api/vector/{STORE_NAME}/{path}");
    json_body(
        request_project(router, Method::POST, &path, project, Some(body)).await?,
        status,
    )
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn native_vector_store_full_lifecycle() -> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(true).await?;
    let base = format!("/api/vector/{STORE_NAME}");

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/create-index"),
        Some(json!({"indexName":"embeddings","dimension":4,"metric":"cosine"})),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"success":true})
    );

    let response = request(&router, Method::GET, &format!("{base}/indexes"), None).await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!(["embeddings"])
    );

    let response = request(
        &router,
        Method::GET,
        &format!("{base}/indexes/embeddings"),
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"dimension":4,"count":0,"metric":"cosine"})
    );

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/upsert"),
        Some(json!({
            "indexName":"embeddings",
            "ids":["v1","v2","v3"],
            "vectors":[[1,0,0,0],[0.9,0.1,0,0],[0,1,0,0]],
            "metadata":[{"tag":"a"},{"tag":"b","labels":["gold","silver"]},{"tag":"c","labels":["gold"]}]
        })),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"ids":["v1","v2","v3"]})
    );

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/query"),
        Some(json!({
            "indexName":"embeddings",
            "queryVector":[1,0,0,0],
            "topK":3,
            "includeVector":true
        })),
    )
    .await?;
    let results = json_body(response, StatusCode::OK).await?;
    let results = results.as_array().ok_or("query results not an array")?;
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["id"], json!("v1"));
    assert_eq!(results[1]["id"], json!("v2"));
    assert_eq!(results[2]["id"], json!("v3"));
    assert_eq!(results[0]["metadata"], json!({"tag":"a"}));
    assert_eq!(results[0]["vector"], json!([1, 0, 0, 0]));
    let score0 = results[0]["score"].as_f64().ok_or("score missing")?;
    let score1 = results[1]["score"].as_f64().ok_or("score missing")?;
    assert!(
        score0 > score1,
        "cosine ordering broken: {score0} <= {score1}"
    );

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/query"),
        Some(json!({
            "indexName":"embeddings",
            "queryVector":[1,0,0,0],
            "topK":3,
            "filter":{"tag":{"$eq":"b"}}
        })),
    )
    .await?;
    let filtered = json_body(response, StatusCode::OK).await?;
    let filtered = filtered.as_array().ok_or("filtered results not an array")?;
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0]["id"], json!("v2"));

    for (filter, expected) in [
        (json!({"$or":[{}]}), json!([])),
        (json!({"$nor":[{}]}), json!(["v1", "v2", "v3"])),
        (json!({"$and":[{}]}), json!(["v1", "v2", "v3"])),
        (json!({"$or":[{}, {"tag":"b"}]}), json!(["v2"])),
        (json!({"labels":{"$all":["gold","silver"]}}), json!(["v2"])),
        (
            json!({"labels":{"$contains":["gold"]}}),
            json!(["v2", "v3"]),
        ),
    ] {
        let results = post(
            &router,
            "query",
            json!({
                "indexName":"embeddings", "queryVector":[1,0,0,0], "topK":3, "filter":filter
            }),
            StatusCode::OK,
        )
        .await?;
        let results = results.as_array().ok_or("filtered results not an array")?;
        assert_eq!(
            json!(results.iter().map(|row| &row["id"]).collect::<Vec<_>>()),
            expected
        );
    }

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/upsert"),
        Some(json!({"indexName":"embeddings","vectors":[[1,2,3]]})),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::BAD_REQUEST).await?,
        json!({"error":"Vector dimension mismatch: Index \"embeddings\" expects 4 dimensions but got 3 dimensions. Either use a matching embedding model or delete and recreate the index with the new dimension."})
    );

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/query"),
        Some(json!({"indexName":"embeddings","queryVector":[1,2,3],"topK":3})),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::BAD_REQUEST).await?,
        json!({"error":"expected 4 dimensions, not 3"})
    );

    let response = request(
        &router,
        Method::GET,
        "/api/vector/other-store/indexes",
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::NOT_FOUND).await?,
        json!({"error":"Vector with name other-store not found"})
    );

    let response = request(&router, Method::GET, "/api/vectors", None).await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"vectors":[{"name":STORE_NAME,"id":STORE_NAME,"type":"PgVector"}]})
    );

    let response = request(
        &router,
        Method::DELETE,
        &format!("{base}/indexes/embeddings"),
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"success":true})
    );
    let response = request(&router, Method::GET, &format!("{base}/indexes"), None).await?;
    assert_eq!(json_body(response, StatusCode::OK).await?, json!([]));
    let response = request(
        &router,
        Method::GET,
        &format!("{base}/indexes/embeddings"),
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::NOT_FOUND).await?,
        json!({"error":"Vector index \"embeddings\" does not exist in this store; legacy relations are not adopted"})
    );
    post(
        &router,
        "create-index",
        json!({"indexName":"embeddings","dimension":4,"metric":"cosine"}),
        StatusCode::OK,
    )
    .await?;
    post(&router, "upsert", json!({"indexName":"embeddings","ids":["v1"],"vectors":[[1,0,0,0]],"metadata":[{"tag":"a"}]}), StatusCode::OK).await?;
    let response = request(
        &router,
        Method::GET,
        &format!("{base}/indexes/embeddings"),
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"dimension":4,"count":1,"metric":"cosine"})
    );
    let results = post(
        &router,
        "query",
        json!({"indexName":"embeddings","queryVector":[1,0,0,0],"topK":1}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        results,
        json!([{"id":"v1","score":1,"metadata":{"tag":"a"}}])
    );
    Ok(())
}

#[test]
fn named_store_requires_dedicated_schema() {
    assert_eq!(vector_config().store_name, "factory-vectors");
    let with_schema = |schema: Option<&str>| {
        VectorPgConfig::from_env(|name| match name {
            "SCARLETT_VECTOR_STORE_NAME" => Some(STORE_NAME.to_owned()),
            "SCARLETT_VECTOR_SCHEMA" => schema.map(str::to_owned),
            _ => None,
        })
    };
    assert!(
        with_schema(None)
            .expect_err("missing schema")
            .message
            .contains("dedicated schema")
    );
    assert!(
        with_schema(Some("public"))
            .expect_err("public schema")
            .message
            .contains("non-public")
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn vector_store_refuses_to_adopt_relations() -> Result<(), Box<dyn Error>> {
    let (db, pool) = database(true).await?;
    sqlx::raw_sql("CREATE SCHEMA legacy_vectors;
        CREATE TABLE public.old_vectors (vector_id text UNIQUE, embedding vector_ops.vector(2), metadata jsonb);
        CREATE TABLE legacy_vectors.old_vectors (LIKE public.old_vectors INCLUDING ALL)")
        .execute(&pool).await?;
    let mut config = vector_config();
    config.schema = "legacy_vectors".into();
    let Err(error) = VectorPgStore::open(pool.clone(), config).await else {
        panic!("an existing legacy schema was admitted");
    };
    assert_eq!(error.status, 409);
    assert!(
        error
            .message
            .contains("Legacy schema adoption and migration are not supported")
    );

    let router = mounted(&db, &pool, Some(vector_config())).await?;
    sqlx::query("CREATE TABLE owned_vectors.stray (LIKE public.old_vectors INCLUDING ALL)")
        .execute(&pool)
        .await?;
    let response = request(
        &router,
        Method::GET,
        "/api/vector/factory-vectors/indexes",
        None,
    )
    .await?;
    assert_eq!(json_body(response, StatusCode::OK).await?, json!([]));
    assert!(
        describe(&router, "old_vectors", StatusCode::NOT_FOUND).await?["error"]
            .as_str()
            .is_some_and(|message| message.contains("legacy relations are not adopted"))
    );
    assert!(
        describe(&router, "stray", StatusCode::CONFLICT).await?["error"]
            .as_str()
            .is_some_and(|message| message.contains("Legacy index adoption"))
    );
    post(
        &router,
        "create-index",
        json!({"indexName":"stray","dimension":2}),
        StatusCode::CONFLICT,
    )
    .await?;
    let modified: bool = sqlx::query_scalar(
        "SELECT EXISTS (
        SELECT FROM information_schema.columns WHERE table_name IN ('old_vectors','stray')
          AND column_name = 'namespace')",
    )
    .fetch_one(&pool)
    .await?;
    assert!(!modified, "legacy relations must remain untouched");
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn delete_respects_namespace_boundaries_and_store_ownership() -> Result<(), Box<dyn Error>> {
    let (db, pool) = database(true).await?;
    let mut config = vector_config();
    let a = mounted(&db, &pool, Some(config.clone())).await?;
    config.namespace = "other".into();
    let b = mounted(&db, &pool, Some(config)).await?;
    post(
        &a,
        "create-index",
        json!({"indexName":"solo","dimension":2}),
        StatusCode::OK,
    )
    .await?;
    post(
        &a,
        "upsert",
        json!({"indexName":"solo","ids":["a1"],"vectors":[[1,0]]}),
        StatusCode::OK,
    )
    .await?;
    post(
        &a,
        "create-index",
        json!({"indexName":"shared_idx","dimension":2}),
        StatusCode::OK,
    )
    .await?;
    post(
        &a,
        "upsert",
        json!({"indexName":"shared_idx","ids":["a1"],"vectors":[[1,0]],"metadata":[{"who":"a"}]}),
        StatusCode::OK,
    )
    .await?;
    post(
        &b,
        "upsert",
        json!({"indexName":"shared_idx","ids":["b1"],"vectors":[[0,1]],"metadata":[{"who":"b"}]}),
        StatusCode::OK,
    )
    .await?;

    let rejection = json_body(
        request(
            &a,
            Method::DELETE,
            &format!("/api/vector/{STORE_NAME}/indexes/shared_idx"),
            None,
        )
        .await?,
        StatusCode::CONFLICT,
    )
    .await?;
    assert!(
        rejection["error"]
            .as_str()
            .is_some_and(|message| message.contains("shared with other namespaces"))
    );
    assert_eq!(
        describe(&a, "shared_idx", StatusCode::OK).await?["count"],
        json!(1)
    );
    assert_eq!(
        describe(&b, "shared_idx", StatusCode::OK).await?["count"],
        json!(1)
    );

    let response = request(
        &a,
        Method::DELETE,
        &format!("/api/vector/{STORE_NAME}/indexes/solo"),
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"success":true})
    );
    let response = request(
        &a,
        Method::DELETE,
        &format!("/api/vector/{STORE_NAME}/indexes/solo"),
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"success":true})
    );
    let listed = json_body(
        request(
            &a,
            Method::GET,
            &format!("/api/vector/{STORE_NAME}/indexes"),
            None,
        )
        .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(listed, json!(["shared_idx"]));

    let wrong = request(
        &a,
        Method::DELETE,
        "/api/vector/other-store/indexes/shared_idx",
        None,
    )
    .await?;
    assert_eq!(
        json_body(wrong, StatusCode::NOT_FOUND).await?,
        json!({"error":"Vector with name other-store not found"})
    );
    assert_eq!(
        describe(&a, "shared_idx", StatusCode::OK).await?["count"],
        json!(1)
    );

    sqlx::raw_sql("CREATE TABLE owned_vectors.squatter (vector_id text PRIMARY KEY, embedding vector_ops.vector(2), metadata jsonb, namespace varchar(255)); INSERT INTO owned_vectors.squatter VALUES ('s1', '[1,0]', '{}', 'default')")
        .execute(&pool).await?;
    let squatter = json_body(
        request(
            &a,
            Method::DELETE,
            &format!("/api/vector/{STORE_NAME}/indexes/squatter"),
            None,
        )
        .await?,
        StatusCode::CONFLICT,
    )
    .await?;
    assert!(
        squatter["error"]
            .as_str()
            .is_some_and(|message| message.contains("Legacy index adoption"))
    );
    let sentinel: String = sqlx::query_scalar("SELECT vector_id FROM owned_vectors.squatter")
        .fetch_one(&pool)
        .await?;
    assert_eq!(sentinel, "s1");
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn vector_caps_charge_distinct_new_keys_and_counts_are_namespace_local()
-> Result<(), Box<dyn Error>> {
    let (db, pool) = database(true).await?;
    let mut config = vector_config();
    config.max_rows = 2;
    let a = mounted(&db, &pool, Some(config.clone())).await?;
    config.namespace = "other".into();
    let b = mounted(&db, &pool, Some(config)).await?;
    post(
        &a,
        "create-index",
        json!({"indexName":"embeddings","dimension":2}),
        StatusCode::OK,
    )
    .await?;
    let ids = post(&a, "upsert", json!({
        "indexName":"embeddings","ids":["shared","shared","shared"],"vectors":[[1,0],[1,0],[0,1]],
        "metadata":[{"version":"first"},{"version":"second"},{"version":"last"}]
    }), StatusCode::OK).await?;
    assert_eq!(ids, json!({"ids":["shared","shared","shared"]}));
    let right_after = post(
        &a,
        "query",
        json!({"indexName":"embeddings","queryVector":[1,0]}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        right_after,
        json!([{"id":"shared","score":0,"metadata":{"version":"last"}}])
    );
    post(&b, "upsert", json!({
        "indexName":"embeddings","ids":["shared"],"vectors":[[1,0]],"metadata":[{"version":"other"}]
    }), StatusCode::OK).await?;
    for router in [&a, &b] {
        assert_eq!(
            describe(router, "embeddings", StatusCode::OK).await?,
            json!({"dimension":2,"count":1,"metric":"cosine"})
        );
    }
    post(&a, "upsert", json!({
        "indexName":"embeddings","ids":["shared"],"vectors":[[0,1]],"metadata":[{"version":"updated"}]
    }), StatusCode::OK).await?;
    let rejection = post(
        &b,
        "upsert",
        json!({
            "indexName":"embeddings","ids":["shared","overflow"],"vectors":[[0,1],[1,0]]
        }),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await?;
    assert!(
        rejection["error"]
            .as_str()
            .is_some_and(|message| message.contains("row maximum 2"))
    );
    let query = json!({"indexName":"embeddings","queryVector":[1,0],"topK":2,"includeVector":true});
    assert_eq!(
        post(&a, "query", query.clone(), StatusCode::OK).await?,
        json!([{"id":"shared","score":0,"metadata":{"version":"updated"},"vector":[0,1]}])
    );
    assert_eq!(
        post(&b, "query", query, StatusCode::OK).await?,
        json!([{"id":"shared","score":1,"metadata":{"version":"other"},"vector":[1,0]}])
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn held_write_lock_expires_without_leaking_a_checkout_or_writing()
-> Result<(), Box<dyn Error>> {
    let (db, pool) = database(true).await?;
    let router = mounted(&db, &pool, Some(vector_config())).await?;
    post(
        &router,
        "create-index",
        json!({"indexName":"locked","dimension":2}),
        StatusCode::OK,
    )
    .await?;
    let control = PgPool::connect(&db.url()).await?;
    let mut tx = control.begin().await?;
    sqlx::query("LOCK TABLE owned_vectors.locked IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    let upsert = json!({"indexName":"locked","ids":["should-not-appear"],"vectors":[[1,0]]});
    let error = post(&router, "upsert", upsert, StatusCode::GATEWAY_TIMEOUT).await?;
    assert_eq!(error, json!({"error":"Vector database deadline exceeded"}));
    tx.rollback().await?;
    assert_eq!(
        describe(&router, "locked", StatusCode::OK).await?["count"],
        json!(0)
    );
    let upsert = json!({"indexName":"locked","ids":["written"],"vectors":[[1,0]]});
    post(&router, "upsert", upsert, StatusCode::OK).await?;
    assert_eq!(
        describe(&router, "locked", StatusCode::OK).await?["count"],
        json!(1)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn later_database_failure_rolls_back_a_vector_batch() -> Result<(), Box<dyn Error>> {
    let (db, pool) = database(true).await?;
    let router = mounted(&db, &pool, Some(vector_config())).await?;
    post(
        &router,
        "create-index",
        json!({"indexName":"batch","dimension":2}),
        StatusCode::OK,
    )
    .await?;
    post(
        &router,
        "upsert",
        json!({"indexName":"batch","ids":["id0000"],"vectors":[[1,0]],
        "metadata":[{"version":"before"}]}),
        StatusCode::OK,
    )
    .await?;
    sqlx::query("ALTER TABLE owned_vectors.batch ADD CHECK (vector_id <> 'id0256')")
        .execute(&pool)
        .await?;
    let ids: Vec<_> = (0..257).map(|i| format!("id{i:04}")).collect();
    post(
        &router,
        "upsert",
        json!({"indexName":"batch","ids":ids,"vectors":vec![[0,1];257]}),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await?;
    assert_eq!(
        describe(&router, "batch", StatusCode::OK).await?["count"],
        json!(1)
    );
    assert_eq!(
        post(
            &router,
            "query",
            json!({"indexName":"batch","queryVector":[1,0],"includeVector":true}),
            StatusCode::OK
        )
        .await?,
        json!([{"id":"id0000","score":1,"metadata":{"version":"before"},"vector":[1,0]}])
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn long_indexes_keep_their_metrics_and_delete_recreates_with_a_new_metric()
-> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(true).await?;
    let prefix = "x".repeat(62);
    let dot = format!("{prefix}a");
    let distance = format!("{prefix}b");
    for (index, metric, expected) in [
        (&dot, "dotproduct", json!(["long", "near"])),
        (&distance, "euclidean", json!(["near", "far", "long"])),
    ] {
        let created = post(
            &router,
            "create-index",
            json!({"indexName":index,"dimension":2,"metric":metric}),
            StatusCode::OK,
        )
        .await?;
        assert_eq!(created, json!({"success":true}));
        post(
            &router,
            "upsert",
            json!({"indexName":index,"ids":["near","long","far"],"vectors":[[1,0],[4,1],[-2,0]]}),
            StatusCode::OK,
        )
        .await?;
        let results = post(
            &router,
            "query",
            json!({"indexName":index,"queryVector":[1,0],"topK":3}),
            StatusCode::OK,
        )
        .await?;
        let ids: Vec<_> = results
            .as_array()
            .ok_or("array expected")?
            .iter()
            .map(|item| &item["id"])
            .collect();
        assert_eq!(json!(ids), expected);
    }
    post(
        &router,
        "query",
        json!({"indexName":dot,"queryVector":[1,0],"topK":1.5}),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await?;
    post(
        &router,
        "create-index",
        json!({"indexName":dot,"dimension":3}),
        StatusCode::CONFLICT,
    )
    .await?;
    let path = format!("/api/vector/{STORE_NAME}/indexes/{dot}");
    let response = request(&router, Method::DELETE, &path, None).await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"success":true})
    );
    let response = request(&router, Method::DELETE, &path, None).await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"success":true})
    );
    assert_eq!(
        describe(&router, &dot, StatusCode::NOT_FOUND).await?["error"].as_str(),
        Some(
            format!(
                "Vector index {dot:?} does not exist in this store; legacy relations are not adopted"
            )
            .as_str()
        )
    );
    post(
        &router,
        "create-index",
        json!({"indexName":dot,"dimension":2,"metric":"euclidean"}),
        StatusCode::OK,
    )
    .await?;
    post(
        &router,
        "upsert",
        json!({"indexName":dot,"ids":["near","long","far"],"vectors":[[1,0],[4,1],[-2,0]]}),
        StatusCode::OK,
    )
    .await?;
    let changed = post(
        &router,
        "query",
        json!({"indexName":dot,"queryVector":[1,0],"topK":1}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(changed, json!([{"id":"near","score":1,"metadata":{}}]));
    assert_eq!(
        describe(&router, &dot, StatusCode::OK).await?,
        json!({"dimension":2,"count":3,"metric":"euclidean"})
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn a_conflicting_physical_name_rolls_back_create_and_preserves_its_owner()
-> Result<(), Box<dyn Error>> {
    let (db, pool) = database(true).await?;
    let router = mounted(&db, &pool, Some(vector_config())).await?;
    let physical = "owned_vectors._scarlett_vec_8bbc81d323c650ada9b49611e3e372fc19a98bd1_ivf";
    sqlx::raw_sql(&format!(
        "CREATE TABLE {physical} (n integer); INSERT INTO {physical} VALUES (42)"
    ))
    .execute(&pool)
    .await?;
    let body = json!({"indexName":"blocked_create","dimension":2});
    post(
        &router,
        "create-index",
        body.clone(),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await?;
    let partial: bool =
        sqlx::query_scalar("SELECT to_regclass('owned_vectors.blocked_create') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(
        !partial,
        "failed physical index DDL must roll back the table too"
    );
    let sentinel: i32 = sqlx::query_scalar(&format!("SELECT n FROM {physical}"))
        .fetch_one(&pool)
        .await?;
    assert_eq!(sentinel, 42);
    sqlx::query(&format!("DROP TABLE {physical}"))
        .execute(&pool)
        .await?;
    assert_eq!(
        post(&router, "create-index", body, StatusCode::OK).await?,
        json!({"success":true})
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn oversized_vector_results_fail_without_partial_payloads() -> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(true).await?;
    post(
        &router,
        "create-index",
        json!({"indexName":"large","dimension":2}),
        StatusCode::OK,
    )
    .await?;
    let ids: Vec<_> = (0..40).map(|i| format!("id{i:02}")).collect();
    let large_metadata = json!({"text":"x".repeat(60_000)});
    post(
        &router,
        "upsert",
        json!({"indexName":"large","ids":ids,"vectors":vec![[1,0];40],
        "metadata":vec![large_metadata;40]}),
        StatusCode::OK,
    )
    .await?;
    let single = post(
        &router,
        "query",
        json!({"indexName":"large","queryVector":[1,0],"topK":1}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(single[0]["id"], "id00");
    assert_eq!(
        single[0]["metadata"]["text"].as_str().map(str::len),
        Some(60_000)
    );
    assert_eq!(
        post(
            &router,
            "query",
            json!({"indexName":"large","queryVector":[1,0],"topK":40}),
            StatusCode::PAYLOAD_TOO_LARGE
        )
        .await?,
        json!({"error":"Vector query result exceeds the metadata or response byte budget"})
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn missing_extension_is_not_installed_by_vector_startup() -> Result<(), Box<dyn Error>> {
    let (_db, pool) = database(true).await?;
    sqlx::query("DROP EXTENSION vector").execute(&pool).await?;
    let Err(error) = VectorPgStore::open(pool.clone(), vector_config()).await else {
        panic!("a vector store was enabled without the extension");
    };
    assert_eq!(error.status, 503);
    let changed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM pg_extension WHERE extname = 'vector')
        OR EXISTS (SELECT FROM pg_namespace WHERE nspname = 'owned_vectors')",
    )
    .fetch_one(&pool)
    .await?;
    assert!(
        !changed,
        "startup must not install pgvector or create the store without it"
    );
    Ok(())
}

#[tokio::test]
async fn unconfigured_store_keeps_older_shapes() -> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(false).await?;
    let response = request(&router, Method::GET, "/api/vectors", None).await?;
    assert_eq!(
        json_body(response, StatusCode::OK).await?,
        json!({"vectors":[]})
    );

    let response = request(
        &router,
        Method::POST,
        "/api/vector/whatever/create-index",
        Some(json!({"indexName":"embeddings","dimension":4,"metric":"cosine"})),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::NOT_FOUND).await?,
        json!({"error":"Vector with name whatever not found"})
    );

    let response = request(&router, Method::GET, "/api/vector/whatever/indexes", None).await?;
    assert_eq!(
        json_body(response, StatusCode::NOT_FOUND).await?,
        json!({"error":"Vector with name whatever not found"})
    );

    let response = request(
        &router,
        Method::DELETE,
        "/api/vector/whatever/indexes/embeddings",
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::NOT_FOUND).await?,
        json!({"error":"Vector with name whatever not found"})
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn semantic_binding_uses_catalog_identity_and_blocks_raw_access() -> Result<(), Box<dyn Error>>
{
    const SELECTOR: &str = "local/bge-small";
    const STORE: &str = "factory-vectors";
    let (db, pool) = database(true).await?;
    let store = VectorPgStore::open(pool.clone(), vector_config())
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    let memory = json!({
        "vector": STORE,
        "embedder": SELECTOR,
        "embedderOptions": {},
        "options": {"semanticRecall": {"indexName": "semantic", "topK": 3}}
    });
    let request = SemanticIndexRequest::from_resolved_memory(&memory)?
        .ok_or("semantic recall unexpectedly disabled")?;
    let dimension = NonZeroU32::new(2).ok_or("zero test dimension")?;
    let identity = LocalEmbedderIdentity::new(SELECTOR, [7; 32], dimension)?;

    store
        .create_index(&json!({"indexName":"semantic","dimension":2,"metric":"cosine"}))
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    store
        .bind_semantic_index(request, identity)
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    let reopened = VectorPgStore::open(pool.clone(), vector_config())
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    let listed = reopened
        .list_indexes()
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    assert_eq!(listed, json!(["semantic"]));
    let raw_upsert = reopened
        .upsert(&json!({"indexName":"semantic","ids":["raw"],"vectors":[[1,0]]}))
        .await;
    assert_eq!(
        raw_upsert.as_ref().err().map(|error| error.status),
        Some(409)
    );
    let raw_query = reopened
        .query(&json!({"indexName":"semantic","queryVector":[1,0]}))
        .await;
    assert_eq!(
        raw_query.as_ref().err().map(|error| error.status),
        Some(409)
    );
    let raw_delete = store.delete_index("semantic").await;
    assert_eq!(
        raw_delete.as_ref().err().map(|error| error.status),
        Some(409)
    );

    store
        .upsert_semantic(
            &json!({"indexName":"semantic","ids":["bound"],"vectors":[[1,0]]}),
            request,
            identity,
        )
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    let http = VectorPgStore::open_http(pool.clone(), vector_config())
        .await
        .map_err(|error| std::io::Error::other(error.message))?
        .project(PROJECT_A.parse()?)
        .map_err(|error| std::io::Error::other(error.message))?;
    assert_eq!(
        http.list_indexes()
            .await
            .map_err(|error| std::io::Error::other(error.message))?,
        json!([])
    );
    let response = store
        .query_semantic(
            &json!({"indexName":"semantic","queryVector":[1,0]}),
            request,
            identity,
        )
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    assert_eq!(
        serde_json::from_str::<Value>(&response)?,
        json!([{"id":"bound","score":1,"metadata":{}}])
    );

    sqlx::query("COMMENT ON TABLE owned_vectors.semantic IS 'scarlett:vector-index:v2:local;local/bge-small;invalid;2'").execute(&pool).await?;
    let malformed_raw = store
        .upsert(&json!({"indexName":"semantic","ids":["invalid"],"vectors":[[1,0]]}))
        .await;
    assert_eq!(
        malformed_raw.as_ref().err().map(|error| error.status),
        Some(409)
    );
    let malformed_rebind = store.bind_semantic_index(request, identity).await;
    assert_eq!(
        malformed_rebind.as_ref().err().map(|error| error.status),
        Some(409)
    );
    sqlx::query("COMMENT ON TABLE owned_vectors.semantic IS 'scarlett:vector-index:v2:local;local/bge-small;0707070707070707070707070707070707070707070707070707070707070707;2'").execute(&pool).await?;

    let other_space = LocalEmbedderIdentity::new(SELECTOR, [8; 32], dimension)?;
    let mismatched = store
        .query_semantic(
            &json!({"indexName":"semantic","queryVector":[1,0]}),
            request,
            other_space,
        )
        .await;
    assert_eq!(
        mismatched.as_ref().err().map(|error| error.status),
        Some(409)
    );
    let metric_change = store
        .create_index(&json!({"indexName":"semantic","dimension":2,"metric":"euclidean"}))
        .await;
    assert_eq!(
        metric_change.as_ref().err().map(|error| error.status),
        Some(409)
    );
    assert_eq!(
        store
            .describe_index("semantic")
            .await
            .map_err(|error| std::io::Error::other(error.message))?["metric"],
        json!("cosine")
    );

    let drifted_identity = LocalEmbedderIdentity::new(SELECTOR, [8; 32], dimension)?;
    let drifted_identity_query = store
        .query_semantic(
            &json!({"indexName":"semantic","queryVector":[1,0]}),
            request,
            drifted_identity,
        )
        .await;
    assert_eq!(
        drifted_identity_query
            .as_ref()
            .err()
            .map(|error| error.status),
        Some(409)
    );
    let deleted = store
        .delete_semantic_index(request)
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    assert_eq!(deleted, json!({"success":true}));
    let repeated = store.delete_semantic_index(request).await;
    assert_eq!(repeated.err().map(|error| error.status), Some(404));
    let missing_memory = json!({
        "vector": STORE,
        "embedder": SELECTOR,
        "embedderOptions": {},
        "options": {"semanticRecall": {"indexName": "not_created"}}
    });
    let missing_request = SemanticIndexRequest::from_resolved_memory(&missing_memory)?
        .ok_or("semantic recall unexpectedly disabled")?;
    let missing_delete = store.delete_semantic_index(missing_request).await;
    assert_eq!(
        missing_delete.as_ref().err().map(|error| error.status),
        Some(404)
    );
    let repeated = store.delete_semantic_index(missing_request).await;
    assert_eq!(repeated.err().map(|error| error.status), Some(404));
    // Only raw deletion treats an absent index as success.
    assert_eq!(
        store
            .delete_index("not_created")
            .await
            .map_err(|error| std::io::Error::other(error.message))?,
        json!({"success":true})
    );
    store
        .create_index(&json!({"indexName":"wrong_metric","dimension":2,"metric":"euclidean"}))
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    let metric_memory = json!({
        "vector": STORE,
        "embedder": SELECTOR,
        "embedderOptions": {},
        "options": {"semanticRecall": {"indexName": "wrong_metric"}}
    });
    let metric_request = SemanticIndexRequest::from_resolved_memory(&metric_memory)?
        .ok_or("semantic recall unexpectedly disabled")?;
    assert_eq!(
        store
            .bind_semantic_index(metric_request, identity)
            .await
            .as_ref()
            .err()
            .map(|error| error.status),
        Some(409)
    );
    store
        .upsert(&json!({"indexName":"wrong_metric","ids":["still-raw"],"vectors":[[1,0]]}))
        .await
        .map_err(|error| std::io::Error::other(error.message))?;

    store
        .create_index(&json!({"indexName":"populated_unbound","dimension":2,"metric":"cosine"}))
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    store
        .upsert(&json!({"indexName":"populated_unbound","ids":["existing"],"vectors":[[1,0]]}))
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    let populated_memory = json!({
        "vector": STORE,
        "embedder": SELECTOR,
        "embedderOptions": {},
        "options": {"semanticRecall": {"indexName": "populated_unbound"}}
    });
    let populated_request = SemanticIndexRequest::from_resolved_memory(&populated_memory)?
        .ok_or("semantic recall unexpectedly disabled")?;
    assert_eq!(
        store
            .bind_semantic_index(populated_request, identity)
            .await
            .as_ref()
            .err()
            .map(|error| error.status),
        Some(409)
    );
    let raw_results = store
        .query(&json!({"indexName":"populated_unbound","queryVector":[1,0]}))
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    assert_eq!(
        serde_json::from_str::<Value>(&raw_results)?,
        json!([{"id":"existing","score":1,"metadata":{}}])
    );

    store
        .create_index(&json!({"indexName":"wrong_dimension","dimension":3,"metric":"cosine"}))
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    let dimension_memory = json!({
        "vector": STORE,
        "embedder": SELECTOR,
        "embedderOptions": {},
        "options": {"semanticRecall": {"indexName": "wrong_dimension"}}
    });
    let dimension_request = SemanticIndexRequest::from_resolved_memory(&dimension_memory)?
        .ok_or("semantic recall unexpectedly disabled")?;
    assert_eq!(
        store
            .bind_semantic_index(dimension_request, identity)
            .await
            .as_ref()
            .err()
            .map(|error| error.status),
        Some(409)
    );
    store
        .upsert(&json!({"indexName":"wrong_dimension","ids":["still-raw"],"vectors":[[1,0,0]]}))
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    drop(store);
    drop(pool);
    drop(db);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn body_validation_precedes_store_dispatch() -> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(true).await?;
    let base = format!("/api/vector/{STORE_NAME}");

    let response = request(
        &router,
        Method::GET,
        &format!("{base}/indexes/no-such-index"),
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::BAD_REQUEST).await?,
        json!({"error":"Invalid vector index name or reserved prefix"})
    );

    let response = request(
        &router,
        Method::GET,
        &format!("{base}/indexes/missing"),
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::NOT_FOUND).await?,
        json!({"error":"Vector index \"missing\" does not exist in this store; legacy relations are not adopted"})
    );

    let response = request(
        &router,
        Method::DELETE,
        &format!("{base}/indexes/no-such-index"),
        None,
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::BAD_REQUEST).await?,
        json!({"error":"Invalid vector index name or reserved prefix"})
    );

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/create-index"),
        Some(json!({"indexName":"no-such-index","dimension":2})),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::BAD_REQUEST).await?,
        json!({"error":"Invalid vector index name or reserved prefix"})
    );

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/upsert"),
        Some(json!({"indexName":"no-such-index","vectors":[[1,0]]})),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::BAD_REQUEST).await?,
        json!({"error":"Invalid vector index name or reserved prefix"})
    );

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/query"),
        Some(json!({"indexName":"no-such-index","queryVector":[1,0]})),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::BAD_REQUEST).await?,
        json!({"error":"Invalid vector index name or reserved prefix"})
    );

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/create-index"),
        Some(json!({"indexName":"","dimension":4})),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::BAD_REQUEST).await?,
        json!({"error":"Invalid request index, indexName and positive dimension number are required."})
    );

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/upsert"),
        Some(json!({"indexName":"embeddings","vectors":[]})),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::INTERNAL_SERVER_ERROR).await?,
        json!({"error":"Unknown error"})
    );

    post(
        &router,
        "create-index",
        json!({"indexName":"extra","dimension":2,"unexpected":true}),
        StatusCode::OK,
    )
    .await?;
    post(
        &router,
        "upsert",
        json!({"indexName":"extra","vectors":[[1,0]],"metadata":[],"unexpected":true}),
        StatusCode::OK,
    )
    .await?;
    post(
        &router,
        "query",
        json!({"indexName":"extra","queryVector":[1,0],"unexpected":true}),
        StatusCode::OK,
    )
    .await?;
    post(
        &router,
        "create-index",
        json!({"indexName":"extra","dimension":2}),
        StatusCode::OK,
    )
    .await?;
    let upserted = post(
        &router,
        "upsert",
        json!({"indexName":"extra","vectors":[[1,0]]}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        post(
            &router,
            "query",
            json!({"indexName":"extra","queryVector":[1,0]}),
            StatusCode::OK,
        )
        .await?,
        json!([{"id":upserted["ids"][0].clone(),"score":1,"metadata":{}}])
    );
    assert_eq!(
        json_body(
            request(&router, Method::GET, &format!("{base}/indexes"), None).await?,
            StatusCode::OK,
        )
        .await?,
        json!(["extra"])
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn ma17_http_startup_refuses_unmapped_legacy_rows() -> Result<(), Box<dyn Error>> {
    let (_db, pool) = database(true).await?;
    let legacy = VectorPgStore::open(pool.clone(), vector_config())
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    legacy
        .create_index(&json!({"indexName":"legacy","dimension":2}))
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    legacy
        .upsert(&json!({"indexName":"legacy","ids":["sentinel"],"vectors":[[1,0]]}))
        .await
        .map_err(|error| std::io::Error::other(error.message))?;
    let Err(error) = VectorPgStore::open_http(pool.clone(), vector_config()).await else {
        panic!("project-isolated HTTP startup adopted unmapped legacy rows");
    };
    assert_eq!(error.status, 409);
    assert!(
        error
            .message
            .contains("legacy rows without project ownership")
    );
    let sentinel: String = sqlx::query_scalar(
        "SELECT vector_id FROM owned_vectors.legacy WHERE namespace = 'default'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(sentinel, "sentinel");
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn ma17_vector_project_isolation_validation_and_restart() -> Result<(), Box<dyn Error>> {
    let (db, pool) = database(true).await?;
    let router = mounted_http(&db, &pool, Some(vector_config())).await?;
    let base = format!("/api/vector/{STORE_NAME}");
    post(
        &router,
        "create-index",
        json!({"indexName":"vectors","dimension":4,"metric":"cosine"}),
        StatusCode::OK,
    )
    .await?;
    post(
        &router,
        "upsert",
        json!({"indexName":"vectors","ids":["near","far"],"vectors":[[1,0,0,0],[0,1,0,0]],"metadata":[{"project":"a"},{"project":"a"}]}),
        StatusCode::OK,
    )
    .await?;
    post_as(
        &router,
        "create-index",
        PROJECT_B,
        json!({"indexName":"vectors","dimension":4,"metric":"cosine"}),
        StatusCode::OK,
    )
    .await?;
    post_as(
        &router,
        "upsert",
        PROJECT_B,
        json!({"indexName":"vectors","ids":["near"],"vectors":[[0,0,1,0]],"metadata":[{"project":"b"}]}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        describe(&router, "vectors", StatusCode::OK).await?["count"],
        json!(2)
    );
    assert_eq!(
        describe_as(&router, "vectors", PROJECT_B, StatusCode::OK).await?["count"],
        json!(1)
    );
    let nearest = post(
        &router,
        "query",
        json!({"indexName":"vectors","queryVector":[1,0,0,0],"topK":2}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(nearest[0]["id"], json!("near"));
    assert_eq!(nearest[0]["score"], json!(1));
    assert_eq!(nearest[1]["id"], json!("far"));
    let other = post_as(
        &router,
        "query",
        PROJECT_B,
        json!({"indexName":"vectors","queryVector":[0,0,1,0],"topK":2}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(other.as_array().map(Vec::len), Some(1));
    assert_eq!(other[0]["metadata"], json!({"project":"b"}));
    assert_eq!(
        describe_as(&router, "vectors", PROJECT_B, StatusCode::OK).await?["metric"],
        json!("cosine")
    );
    let wrong = post(
        &router,
        "upsert",
        json!({"indexName":"vectors","vectors":[[1,0,0]]}),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    assert_eq!(
        wrong["error"],
        json!(
            "Vector dimension mismatch: Index \"vectors\" expects 4 dimensions but got 3 dimensions. Either use a matching embedding model or delete and recreate the index with the new dimension."
        )
    );
    let capped = post(
        &router,
        "query",
        json!({"indexName":"vectors","queryVector":[1,0,0,0],"topK":1001}),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await?;
    assert_eq!(
        capped["error"],
        json!("Query topK 1001 exceeds configured maximum 1000.")
    );
    let missing = json_body(
        request(
            &router,
            Method::DELETE,
            &format!("{base}/indexes/ghost"),
            None,
        )
        .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(missing, json!({"success":true}));
    let absent_request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(format!("{base}/indexes"))
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    let absent = json_body(
        timeout(REQUEST_LIMIT, router.clone().oneshot(absent_request)).await??,
        StatusCode::BAD_REQUEST,
    )
    .await?;
    assert_eq!(
        absent,
        json!({"error":"Project is required: send the X-Scarlett-Project header.","code":"project_required"})
    );
    let unknown = json_body(
        request_project(
            &router,
            Method::GET,
            &format!("{base}/indexes"),
            "c1000000-0000-4000-8000-000000000003",
            None,
        )
        .await?,
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(unknown, json!({"error":"Project not found"}));
    let duplicate = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(format!("{base}/indexes"))
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", PROJECT_A)
        .header("x-scarlett-project", PROJECT_B)
        .body(Body::empty())?;
    let response = timeout(REQUEST_LIMIT, router.clone().oneshot(duplicate)).await??;
    assert_eq!(
        json_body(response, StatusCode::BAD_REQUEST).await?["error"],
        json!("X-Scarlett-Project must be sent at most once")
    );
    let deleted = json_body(
        request_project(
            &router,
            Method::DELETE,
            &format!("{base}/indexes/vectors"),
            PROJECT_B,
            None,
        )
        .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(deleted, json!({"success":true}));
    assert_eq!(
        describe(&router, "vectors", StatusCode::OK).await?["count"],
        json!(2)
    );
    assert_eq!(
        describe_as(&router, "vectors", PROJECT_B, StatusCode::NOT_FOUND).await?["error"],
        json!(
            "Vector index \"vectors\" does not exist in this store; legacy relations are not adopted"
        )
    );
    drop(router);
    let restarted = mounted_http(&db, &pool, Some(vector_config())).await?;
    assert_eq!(
        describe(&restarted, "vectors", StatusCode::OK).await?["count"],
        json!(2)
    );
    let persisted = post(
        &restarted,
        "query",
        json!({"indexName":"vectors","queryVector":[1,0,0,0],"topK":1}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(persisted[0]["id"], json!("near"));

    post_as(
        &restarted,
        "create-index",
        PROJECT_B,
        json!({"indexName":"vectors","dimension":2,"metric":"euclidean"}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        describe_as(&restarted, "vectors", PROJECT_B, StatusCode::OK).await?,
        json!({"dimension":2,"count":0,"metric":"euclidean"})
    );
    assert_eq!(
        describe(&restarted, "vectors", StatusCode::OK).await?,
        json!({"dimension":4,"count":2,"metric":"cosine"})
    );
    assert_eq!(
        json_body(
            request_project(
                &restarted,
                Method::GET,
                &format!("{base}/indexes"),
                PROJECT_A,
                None,
            )
            .await?,
            StatusCode::OK,
        )
        .await?,
        json!(["vectors"])
    );
    post_as(
        &restarted,
        "create-index",
        PROJECT_B,
        json!({"indexName":"only_b","dimension":2}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        json_body(
            request_project(
                &restarted,
                Method::GET,
                &format!("{base}/indexes"),
                PROJECT_A,
                None,
            )
            .await?,
            StatusCode::OK,
        )
        .await?,
        json!(["vectors"])
    );
    assert_eq!(
        describe(&restarted, "only_b", StatusCode::NOT_FOUND).await?["error"],
        json!(
            "Vector index \"only_b\" does not exist in this store; legacy relations are not adopted"
        )
    );
    post(
        &restarted,
        "create-index",
        json!({"indexName":"empty_a","dimension":2}),
        StatusCode::OK,
    )
    .await?;
    post_as(
        &restarted,
        "upsert",
        PROJECT_B,
        json!({"indexName":"empty_a","ids":["b"],"vectors":[[1,0]]}),
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(
        json_body(
            request_project(
                &restarted,
                Method::DELETE,
                &format!("{base}/indexes/empty_a"),
                PROJECT_B,
                None,
            )
            .await?,
            StatusCode::OK,
        )
        .await?,
        json!({"success":true})
    );
    assert_eq!(
        describe(&restarted, "empty_a", StatusCode::OK).await?["count"],
        json!(0)
    );
    assert_eq!(
        json_body(
            request_project(
                &restarted,
                Method::GET,
                &format!("{base}/indexes"),
                PROJECT_B,
                None,
            )
            .await?,
            StatusCode::OK,
        )
        .await?,
        json!(["vectors", "only_b"])
    );
    let empty_deleted = json_body(
        request_project(
            &restarted,
            Method::DELETE,
            &format!("{base}/indexes/vectors"),
            PROJECT_B,
            None,
        )
        .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(empty_deleted, json!({"success":true}));
    assert_eq!(
        describe(&restarted, "vectors", StatusCode::OK).await?["count"],
        json!(2)
    );
    assert_eq!(
        describe_as(&restarted, "vectors", PROJECT_B, StatusCode::NOT_FOUND).await?["error"],
        json!(
            "Vector index \"vectors\" does not exist in this store; legacy relations are not adopted"
        )
    );

    let solo = mounted_http(&db, &pool, Some(vector_config())).await?;
    let solo_request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(format!("/api/vector/{STORE_NAME}/indexes"))
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    let selected = json_body(
        timeout(REQUEST_LIMIT, solo.oneshot(solo_request)).await??,
        StatusCode::BAD_REQUEST,
    )
    .await?;
    assert_eq!(
        selected["error"],
        json!("Project is required: send the X-Scarlett-Project header.")
    );
    Ok(())
}

async fn request_ns(router: &Router, method: Method, path: &str, ns: &str, body: Option<Value>) -> Result<Response, Box<dyn Error>> {
    let builder = Request::builder().method(method).uri(path).header("origin", "http://localhost").header(header::HOST, "localhost").header("x-vector-namespace", ns);
    let request = match body {
        Some(value) => builder.header(header::CONTENT_TYPE, "application/json").body(Body::from(value.to_string()))?,
        None => builder.body(Body::empty())?,
    };
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn ma17_vector_contract() -> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(true).await?;
    let base = format!("/api/vector/{STORE_NAME}");
    post(&router, "create-index", json!({"indexName":"ma17","dimension":4,"metric":"cosine"}), StatusCode::OK).await?;
    post(&router, "upsert", json!({"indexName":"ma17","ids":["a1"],"vectors":[[1,0,0,0]],"metadata":[{"tag":"a"}]}), StatusCode::OK).await?;
    let results = post(&router, "query", json!({"indexName":"ma17","queryVector":[1,0,0,0],"topK":1}), StatusCode::OK).await?;
    assert_eq!(results, json!([{"id":"a1","score":1,"metadata":{"tag":"a"}}]));
    let response = request(&router, Method::POST, &format!("{base}/upsert"), Some(json!({"indexName":"ma17","vectors":[[1,0,0]]}))).await?;
    assert_eq!(json_body(response, StatusCode::BAD_REQUEST).await?["error"], json!("Vector dimension mismatch: Index \"ma17\" expects 4 dimensions but got 3 dimensions. Either use a matching embedding model or delete and recreate the index with the new dimension."));
    let response = request(&router, Method::POST, &format!("{base}/upsert"), Some(json!({"indexName":"ma17","vectors":[[1,0,0,0]],"metadata":[{"a'b":1}]}))).await?;
    assert_eq!(json_body(response, StatusCode::OK).await?["ids"], json!(["a1"]));
    let response = request(&router, Method::POST, &format!("{base}/query"), Some(json!({"indexName":"ma17","queryVector":[1,0,0,0],"topK":1,"filter":{"a'b":{"$eq":1}}}))).await?;
    assert_eq!(json_body(response, StatusCode::BAD_REQUEST).await?["error"], json!("Invalid field key segment: a'b in a'b"));
    let response = request(&router, Method::POST, &format!("{base}/query"), Some(json!({"indexName":"ghost","queryVector":[1,0,0,0]}))).await?;
    assert_eq!(json_body(response, StatusCode::NOT_FOUND).await?["error"], json!("Vector index \"ghost\" does not exist in this store; legacy relations are not adopted"));
    let response = request(&router, Method::DELETE, &format!("{base}/indexes/ghost"), None).await?;
    assert_eq!(json_body(response, StatusCode::NOT_FOUND).await?["error"], json!("Vector index \"ghost\" does not exist in this store; legacy relations are not adopted"));
    let response = request(&router, Method::POST, &format!("{base}/query"), Some(json!({"indexName":"ma17","queryVector":[1,0,0,0],"topK":1001}))).await?;
    assert_eq!(json_body(response, StatusCode::BAD_REQUEST).await?["error"], json!("Query topK 1001 exceeds configured maximum 1000."));
    let response = request_ns(&router, Method::POST, &format!("{base}/upsert"), "tenant-b", Some(json!({"indexName":"ma17","ids":["b1"],"vectors":[[0,1,0,0]],"metadata":[{"tag":"b"}]}))).await?;
    assert_eq!(json_body(response, StatusCode::OK).await?["ids"], json!(["b1"]));
    let response = request_ns(&router, Method::GET, &format!("{base}/indexes/ma17"), "tenant-b", None).await?;
    assert_eq!(json_body(response, StatusCode::OK).await?, json!({"dimension":4,"count":1,"metric":"cosine"}));
    let response = request_ns(&router, Method::POST, &format!("{base}/query"), "tenant-b", Some(json!({"indexName":"ma17","queryVector":[1,0,0,0],"topK":10}))).await?;
    let results = json_body(response, StatusCode::OK).await?;
    assert_eq!(results.as_array().map(|rows| rows.len()), Some(1));
    let response = request_ns(&router, Method::POST, &format!("{base}/query"), "tenant-a", Some(json!({"indexName":"ma17","queryVector":[1,0,0,0],"topK":10}))).await?;
    let results = json_body(response, StatusCode::OK).await?;
    assert_eq!(results.as_array().map(|rows| rows.len()), Some(0));
    let response = request(&router, Method::POST, &format!("{base}/query"), Some(json!({"indexName":"ma17","queryVector":[1,0,0,0],"topK":10}))).await?;
    let results = json_body(response, StatusCode::OK).await?;
    assert_eq!(results.as_array().map(|rows| rows.len()), Some(1));
    Ok(())
}
