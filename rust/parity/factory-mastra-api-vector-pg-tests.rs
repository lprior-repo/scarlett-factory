use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::response::Response;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio::time::timeout;
use tower::ServiceExt as _;

use crate::units::{DispatchRuntime, Original, factory_mastra_api_vector_pg::VectorPgConfig};

const REQUEST_LIMIT: Duration = Duration::from_secs(10);
const STORE_NAME: &str = "factory-vectors";

fn staged_prefix() -> Result<PathBuf, Box<dyn Error>> {
    let home = std::env::var("HOME").map_err(|_| "HOME not set for staged pgvector prefix")?;
    let prefix = PathBuf::from(home).join(".cache/scarlett-pgvector-pg18");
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
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost");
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
    VectorPgConfig {
        store_name: STORE_NAME.to_owned(),
        namespace: "default".to_owned(),
        schema: "public".to_owned(),
        max_dimension: 2000,
        max_rows: 1_000_000,
        max_top_k: 1000,
        max_metadata_bytes: 65_536,
    }
}

async fn build_router(with_store: bool) -> Result<(Router, ReplayDb), Box<dyn Error>> {
    let prefix = staged_prefix()?;
    let db = ReplayDb::start(ToolPaths::new(
        prefix.join("bin/initdb"),
        prefix.join("bin/pg_ctl"),
    ))
    .await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
        .execute(&pool)
        .await?;
    let mut storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    if with_store {
        storage.vector_store = Some(Arc::new(
            crate::units::factory_mastra_api_vector_pg::VectorPgStore::new(pool.clone(), vector_config()),
        ));
    }
    let (_shutdown, shutdown_rx) = watch::channel(false);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        Original::Disabled,
        DispatchRuntime::new(pool.clone(), shutdown_rx),
    );
    Ok((router, db))
}

#[tokio::test]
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
    assert_eq!(json_body(response, StatusCode::OK).await?, json!(["embeddings"]));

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
            "metadata":[{"tag":"a"},{"tag":"b"},{"tag":"c"}]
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
    assert_eq!(results[0]["vector"], json!([1,0,0,0]));
    let score0 = results[0]["score"].as_f64().ok_or("score missing")?;
    let score1 = results[1]["score"].as_f64().ok_or("score missing")?;
    assert!(score0 > score1, "cosine ordering broken: {score0} <= {score1}");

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

    let response = request(
        &router,
        Method::POST,
        &format!("{base}/upsert"),
        Some(json!({"indexName":"embeddings","vectors":[[1,2,3]]})),
    )
    .await?;
    assert_eq!(
        json_body(response, StatusCode::INTERNAL_SERVER_ERROR).await?,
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
        json_body(response, StatusCode::INTERNAL_SERVER_ERROR).await?,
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
    Ok(())
}

#[tokio::test]
async fn unconfigured_store_keeps_legacy_shapes() -> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(false).await?;
    let response = request(&router, Method::GET, "/api/vectors", None).await?;
    assert_eq!(json_body(response, StatusCode::OK).await?, json!({"vectors":[]}));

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

    let response = request(
        &router,
        Method::GET,
        "/api/vector/whatever/indexes",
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
async fn body_validation_precedes_store_dispatch() -> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(true).await?;
    let base = format!("/api/vector/{STORE_NAME}");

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
    Ok(())
}
#[tokio::test]
async fn create_index_direct_call() -> Result<(), Box<dyn Error>> {
    let prefix = staged_prefix()?;
    let db = ReplayDb::start(ToolPaths::new(
        prefix.join("bin/initdb"),
        prefix.join("bin/pg_ctl"),
    ))
    .await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
        .execute(&pool)
        .await?;
    let store = crate::units::factory_mastra_api_vector_pg::VectorPgStore::new(
        pool,
        vector_config(),
    );
    let result = store
        .create_index(&json!({"indexName":"embeddings","dimension":4,"metric":"cosine"}))
        .await;
    match result {
        Ok(value) => eprintln!("CREATE_INDEX_OK {value}"),
        Err(error) => eprintln!("CREATE_INDEX_ERR {} {}", error.status, error.message),
    }
    match store.list_indexes().await {
        Ok(value) => eprintln!("LIST_INDEXES_OK {value}"),
        Err(error) => eprintln!("LIST_INDEXES_ERR {} {}", error.status, error.message),
    }
    match store.describe_index("embeddings").await {
        Ok(value) => eprintln!("DESCRIBE_OK {value}"),
        Err(error) => eprintln!("DESCRIBE_ERR {} {}", error.status, error.message),
    }
    let upsert_body = json!({"indexName":"embeddings","vectors":[[0.1,0.2,0.3,0.4],[0.9,0.1,0.0,0.2]],"ids":["v1","v2"]});
    match store.upsert(&upsert_body).await {
        Ok(value) => eprintln!("UPSERT_OK {value}"),
        Err(error) => eprintln!("UPSERT_ERR {} {}", error.status, error.message),
    }
    let query_body = json!({"indexName":"embeddings","queryVector":[0.1,0.2,0.3,0.4],"topK":3});
    match store.query(&query_body).await {
        Ok(value) => eprintln!("QUERY_OK {value}"),
        Err(error) => eprintln!("QUERY_ERR {} {}", error.status, error.message),
    }
    Ok(())
}
