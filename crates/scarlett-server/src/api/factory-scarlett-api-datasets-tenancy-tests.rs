use super::*;
use axum::Router;
use axum::body::{Body, to_bytes};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::error::Error;
use tower::ServiceExt;

async fn req(router: &Router, method: Method, uri: &str, body: Value) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = axum::http::Request::builder().method(method).uri(uri).header("origin", "http://localhost").header("host", "localhost").header("content-type", "application/json").header("x-scarlett-project", PROJECT_ID).body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let data = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&data)?))
}

async fn seed_dataset(pool: &PgPool, id: &str, _org: &str) -> Result<(), Box<dyn Error>> {
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES($1,$2,0,'local',$3,now(),now())").bind(id).bind(id).bind(PROJECT_ID).execute(pool).await?;
    Ok(())
}

async fn seed_experiment(pool: &PgPool, id: &str, dataset_id: &str, _org: &str) -> Result<(), Box<dyn Error>> {
    sqlx::query("INSERT INTO scarlett_experiments(id,name,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"organizationId\",\"projectId\",\"createdAt\",\"startedAt\",\"updatedAt\") VALUES($1,$1,'pending',1,0,0,0,$2,0,'local',$3,now(),now(),now())").bind(id).bind(dataset_id).bind(PROJECT_ID).execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn get_dataset_tenancy_mismatch_is_404() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_dataset(&pool, "ds-org", "org-a").await?;
    let (status, body) = req(&router, Method::GET, "/api/datasets/ds-org", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = req(&router, Method::GET, "/api/datasets/ds-org?organizationId=other", Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "Dataset not found");
    Ok(())
}

#[tokio::test]
async fn get_any_experiment_tenancy_mismatch_is_404() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_dataset(&pool, "ds-exp", "org-a").await?;
    seed_experiment(&pool, "exp-1", "ds-exp", "org-a").await?;
    let (status, body) = req(&router, Method::GET, "/api/experiments/exp-1", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = req(&router, Method::GET, "/api/experiments/exp-1?organizationId=other", Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "Experiment not found: exp-1");
    Ok(())
}

#[tokio::test]
async fn history_unknown_item_is_empty_200() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let (status, body) = req(&router, Method::GET, "/api/datasets/ds/items/zz/history", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["history"], json!([]));
    Ok(())
}

#[tokio::test]
async fn item_version_missing_dataset_is_dataset_404() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let (status, body) = req(&router, Method::GET, "/api/datasets/nope/items/x/versions/1", Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "Dataset not found");
    Ok(())
}

#[tokio::test]
async fn update_experiment_rejects_unknown_key() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_dataset(&pool, "ds-upd", "org-a").await?;
    seed_experiment(&pool, "exp-upd", "ds-upd", "org-a").await?;
    let (status, body) = req(&router, Method::PATCH, "/api/datasets/ds-upd/experiments/exp-upd", json!({"status":"completed"})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "Invalid request body");
    Ok(())
}
