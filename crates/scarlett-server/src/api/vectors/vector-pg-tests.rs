use std::error::Error;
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

#[path = "chunk_retrieval_tests.rs"]
mod chunk_retrieval_tests;
#[path = "graph_query_tests.rs"]
mod graph_query_tests;
include!("vector_lifecycle_tests.rs");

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
    for marker in ["scarlett:vector-index:v1", "scarlett:vector-index:v2:local;local/bge-small;invalid;2"] {
        sqlx::query(&format!("COMMENT ON TABLE owned_vectors.legacy IS '{marker}'")).execute(&pool).await?;
        let Err(error) = VectorPgStore::open_http(pool.clone(), vector_config()).await else {
            panic!("project-isolated HTTP startup adopted unmapped legacy rows");
        };
        assert_eq!(error.status, 409);
        assert!(error.message.contains("legacy rows without project ownership"));
    }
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
