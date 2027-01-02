use super::*;
use axum::Router;
use axum::body::{Body, to_bytes};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::error::Error;
use tower::ServiceExt;

async fn req(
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

async fn seed_dataset(pool: &PgPool, id: &str, _org: &str) -> Result<(), Box<dyn Error>> {
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES($1,$2,0,'local',$3,now(),now())").bind(id).bind(id).bind(PROJECT_ID).execute(pool).await?;
    Ok(())
}

async fn seed_experiment(
    pool: &PgPool,
    id: &str,
    dataset_id: &str,
    _org: &str,
) -> Result<(), Box<dyn Error>> {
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
    let (status, body) = req(
        &router,
        Method::GET,
        "/api/datasets/ds-org?organizationId=other",
        Value::Null,
    )
    .await?;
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
    let (status, body) = req(
        &router,
        Method::GET,
        "/api/experiments/exp-1?organizationId=other",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "Experiment not found: exp-1");
    Ok(())
}

#[tokio::test]
async fn history_unknown_item_is_empty_200() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let (status, body) = req(
        &router,
        Method::GET,
        "/api/datasets/ds/items/zz/history",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["history"], json!([]));
    Ok(())
}

#[tokio::test]
async fn item_version_missing_dataset_is_dataset_404() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let (status, body) = req(
        &router,
        Method::GET,
        "/api/datasets/nope/items/x/versions/1",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "Dataset not found");
    Ok(())
}

#[tokio::test]
async fn experiment_result_writes_require_experiment_project_ownership()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",input,\"createdAt\",\"updatedAt\") VALUES('it-tenant','ds',0,'{\"q\":1}',now(),now())")
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_experiments(id,name,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"organizationId\",\"projectId\",\"createdAt\",\"startedAt\",\"updatedAt\") VALUES('exp-foreign-project','foreign','running',1,0,0,0,'ds',0,'local',$1,now(),now(),now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_experiment_results(id,\"experimentId\",\"itemId\",input,output,\"startedAt\",\"completedAt\",\"retryCount\",attempt,\"organizationId\",\"projectId\",\"createdAt\") VALUES('res-foreign-project','exp-foreign-project','it-tenant','{}','{}',now(),now(),0,0,'local',$1,now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    assert_eq!(
        req(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments/exp-foreign-project/results",
            json!({"itemId":"it-tenant","output":{"answer":1}}),
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: exp-foreign-project"})
        )
    );
    assert_eq!(
        req(
            &router,
            Method::PATCH,
            "/api/datasets/ds/experiments/exp-foreign-project/results/res-foreign-project",
            json!({"status":"reviewed"}),
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: exp-foreign-project"})
        )
    );
    assert_eq!(
        req(
            &router,
            Method::PATCH,
            "/api/datasets/ds/experiments/exp-foreign-project",
            json!({"name":"stolen"}),
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: exp-foreign-project"})
        )
    );
    assert_eq!(
        req(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments/exp-foreign-project/finalize",
            json!({}),
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: exp-foreign-project"})
        )
    );
    let persisted_experiment: (String, String) = sqlx::query_as(
        "SELECT name,status FROM scarlett_experiments WHERE id='exp-foreign-project'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        persisted_experiment,
        ("foreign".to_owned(), "running".to_owned())
    );
    let persisted: (Option<String>, i64) = sqlx::query_as(
        "SELECT (SELECT status FROM scarlett_experiment_results WHERE id='res-foreign-project'),(SELECT count(*) FROM scarlett_experiment_results WHERE \"experimentId\"='exp-foreign-project')",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(persisted, (None, 1));
    Ok(())
}

#[tokio::test]
async fn experiment_scope_requires_exact_org_and_project_including_null_rows()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_dataset(&pool, "ds-scope", "local").await?;
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",input,\"createdAt\",\"updatedAt\") VALUES('it-scope','ds-scope',0,'{\"q\":1}',now(),now())")
        .execute(&pool)
        .await?;
    for (id, project) in [
        ("exp-owned", Some(PROJECT_ID)),
        ("exp-foreign", Some(FOREIGN_PROJECT_ID)),
        ("exp-null", None),
    ] {
        sqlx::query("INSERT INTO scarlett_experiments(id,name,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES($1,$1,'pending',1,0,0,0,'ds-scope',0,'local',$2,now(),now())")
            .bind(id)
            .bind(project)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO scarlett_experiment_results(id,\"experimentId\",\"itemId\",input,output,\"startedAt\",\"completedAt\",\"retryCount\",\"organizationId\",\"projectId\",\"createdAt\") VALUES($1,$2,'it-scope','{}','{}',now(),now(),0,'local',$3,now())")
            .bind(format!("res-{id}"))
            .bind(id)
            .bind(project)
            .execute(&pool)
            .await?;
    }
    for id in ["exp-foreign", "exp-null"] {
        assert_eq!(
            req(
                &router,
                Method::GET,
                &format!("/api/datasets/ds-scope/experiments/{id}"),
                Value::Null,
            )
            .await?,
            (
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment not found: {id}")})
            )
        );
        let (status, listed) = req(
            &router,
            Method::GET,
            &format!("/api/datasets/ds-scope/experiments/{id}/results"),
            Value::Null,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{listed}");
        assert_eq!(
            req(
                &router,
                Method::POST,
                &format!("/api/datasets/ds-scope/experiments/{id}/results"),
                json!({"itemId":"it-scope","output":{"answer":1}}),
            )
            .await?,
            (
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment not found: {id}")})
            )
        );
        assert_eq!(
            req(
                &router,
                Method::PATCH,
                &format!("/api/datasets/ds-scope/experiments/{id}"),
                json!({"name":"stolen"}),
            )
            .await?,
            (
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment not found: {id}")})
            )
        );
        assert_eq!(
            req(
                &router,
                Method::PATCH,
                &format!("/api/datasets/ds-scope/experiments/{id}/results/res-{id}"),
                json!({"status":"reviewed"}),
            )
            .await?,
            (
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment result not found: res-{id}")})
            )
        );
    }
    let (status, owned) = req(
        &router,
        Method::GET,
        "/api/datasets/ds-scope/experiments/exp-owned/results",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{owned}");
    assert_eq!(owned["pagination"]["total"], json!(1));
    assert_eq!(owned["results"][0]["id"], json!("res-exp-owned"));
    let persisted: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM scarlett_experiments WHERE name='stolen'),(SELECT count(*) FROM scarlett_experiment_results WHERE status='reviewed')",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(persisted, (0, 0));
    Ok(())
}

#[tokio::test]
async fn update_experiment_rejects_unknown_key() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_dataset(&pool, "ds-upd", "org-a").await?;
    seed_experiment(&pool, "exp-upd", "ds-upd", "org-a").await?;
    let (status, body) = req(
        &router,
        Method::PATCH,
        "/api/datasets/ds-upd/experiments/exp-upd",
        json!({"status":"completed"}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "Invalid request body");
    Ok(())
}
