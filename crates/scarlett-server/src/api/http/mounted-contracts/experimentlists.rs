use super::*;
use axum::{
    body::{Body, to_bytes},
    http::{Request, header},
};
use tower::ServiceExt as _;

const PROJECT_ID: &str = "b2100000-0000-4000-8000-000000000041";
const FOREIGN_PROJECT_ID: &str = "b2100000-0000-4000-8000-000000000042";

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", PROJECT_ID);
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&value)?)
        }
        None => Body::empty(),
    };
    let response = router.clone().oneshot(builder.body(body)?).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, body))
}

async fn seed_projects(pool: &sqlx::PgPool) -> TestResult {
    for (id, name) in [
        (PROJECT_ID, "Mounted experiment lists"),
        (FOREIGN_PROJECT_ID, "Mounted experiment lists foreign"),
    ] {
        sqlx::query(
            "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', $2, now(), now())",
        )
        .bind(id)
        .bind(name)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn seed_dataset(pool: &sqlx::PgPool, id: &str, project_id: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES($1,$2,0,'local',$3,now(),now())",
    )
    .bind(id)
    .bind(format!("{id} dataset"))
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_experiment(
    pool: &sqlx::PgPool,
    id: &str,
    dataset_id: Option<&str>,
    name: &str,
    project_id: Option<&str>,
    created_at: &str,
) -> TestResult {
    sqlx::query(
        "INSERT INTO scarlett_experiments(id,name,description,metadata,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES($1,$2,$3,$4::jsonb,'completed',3,2,1,0,$5,0,'local',$6,$7::timestamp,now())",
    )
    .bind(id)
    .bind(name)
    .bind(format!("description for {id}"))
    .bind(r#"{"source":"mounted-route-test"}"#)
    .bind(dataset_id)
    .bind(project_id)
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_result(
    pool: &sqlx::PgPool,
    id: &str,
    experiment_id: &str,
    item_id: &str,
    status: &str,
    project_id: &str,
) -> TestResult {
    sqlx::query(
        "INSERT INTO scarlett_experiment_results(id,\"experimentId\",\"itemId\",input,\"startedAt\",\"completedAt\",\"retryCount\",status,\"organizationId\",\"projectId\",\"createdAt\") VALUES($1,$2,$3,'{}'::jsonb,now(),now(),0,$4,'local',$5,now())",
    )
    .bind(id)
    .bind(experiment_id)
    .bind(item_id)
    .bind(status)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_experiment_reads_summary_and_global_delete_cover_seeded_state() -> TestResult {
    let fx = fixture().await?;
    crate::units::datasets::ensure_schema(&fx.pool)
        .await
        .map_err(|error| -> Box<dyn std::error::Error> { error })?;
    seed_projects(&fx.pool).await?;
    let router = router_for(&fx).await?;
    seed_dataset(&fx.pool, "dataset-experiments", PROJECT_ID).await?;
    seed_dataset(&fx.pool, "other-dataset-experiments", FOREIGN_PROJECT_ID).await?;
    seed_experiment(
        &fx.pool,
        "exp-delete",
        Some("dataset-experiments"),
        "Delete target",
        Some(PROJECT_ID),
        "2026-01-01 00:00:00",
    )
    .await?;
    seed_experiment(
        &fx.pool,
        "exp-keep",
        Some("dataset-experiments"),
        "Keep target",
        Some(PROJECT_ID),
        "2026-01-02 00:00:00",
    )
    .await?;
    seed_experiment(
        &fx.pool,
        "exp-other-dataset",
        Some("other-dataset-experiments"),
        "Other dataset target",
        Some(FOREIGN_PROJECT_ID),
        "2026-01-04 00:00:00",
    )
    .await?;
    seed_experiment(
        &fx.pool,
        "exp-unattached",
        None,
        "Unattached target",
        Some(PROJECT_ID),
        "2026-01-03 00:00:00",
    )
    .await?;
    seed_result(
        &fx.pool,
        "result-delete",
        "exp-delete",
        "item-delete",
        "needs-review",
        PROJECT_ID,
    )
    .await?;
    seed_result(
        &fx.pool,
        "result-reviewed",
        "exp-keep",
        "item-reviewed",
        "reviewed",
        PROJECT_ID,
    )
    .await?;
    seed_result(
        &fx.pool,
        "result-complete",
        "exp-keep",
        "item-complete",
        "complete",
        PROJECT_ID,
    )
    .await?;

    let (status, dataset_list) = send(
        &router,
        Method::GET,
        "/api/datasets/dataset-experiments/experiments?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dataset_list["pagination"]["total"], json!(2));
    let dataset_experiments = dataset_list["experiments"]
        .as_array()
        .ok_or("dataset experiment list must be an array")?;
    assert_eq!(dataset_experiments.len(), 2);
    let dataset_ids: Vec<_> = dataset_experiments
        .iter()
        .map(|entry| entry["id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(dataset_ids, ["exp-keep", "exp-delete"]);
    assert!(
        dataset_experiments
            .iter()
            .all(|entry| { entry["datasetId"] == json!("dataset-experiments") })
    );
    let (status, empty_dataset_page) = send(
        &router,
        Method::GET,
        "/api/datasets/dataset-experiments/experiments?page=0&perPage=0",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty_dataset_page["pagination"]["perPage"], json!(0));
    assert_eq!(empty_dataset_page["pagination"]["total"], json!(2));
    assert_eq!(empty_dataset_page["pagination"]["hasMore"], json!(true));
    assert_eq!(empty_dataset_page["experiments"], json!([]));

    let (status, all_experiments) = send(
        &router,
        Method::GET,
        "/api/experiments?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(all_experiments["pagination"]["total"], json!(3));
    let all_rows = all_experiments["experiments"]
        .as_array()
        .ok_or("global experiment list must be an array")?;
    let all_ids: Vec<_> = all_rows
        .iter()
        .map(|entry| entry["id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(all_ids, ["exp-unattached", "exp-keep", "exp-delete"]);
    let (status, empty_global_page) = send(
        &router,
        Method::GET,
        "/api/experiments?page=0&perPage=0",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty_global_page["pagination"]["perPage"], json!(0));
    assert_eq!(empty_global_page["pagination"]["total"], json!(3));
    assert_eq!(empty_global_page["pagination"]["hasMore"], json!(true));
    assert_eq!(empty_global_page["experiments"], json!([]));
    let unattached = all_rows
        .iter()
        .find(|entry| entry["id"] == json!("exp-unattached"))
        .ok_or("unattached experiment missing from global list")?;
    assert!(unattached["datasetId"].is_null());

    let (status, global_list) = send(
        &router,
        Method::GET,
        "/api/experiments?page=0&perPage=2",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(global_list["pagination"]["total"], json!(3));
    assert_eq!(global_list["pagination"]["perPage"], json!(2));
    assert_eq!(global_list["pagination"]["hasMore"], json!(true));
    let paged_ids: Vec<_> = global_list["experiments"]
        .as_array()
        .ok_or("paged experiment list must be an array")?
        .iter()
        .map(|entry| entry["id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(paged_ids, ["exp-unattached", "exp-keep"]);
    let (status, second_page) = send(
        &router,
        Method::GET,
        "/api/experiments?page=1&perPage=2",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second_page["pagination"]["total"], json!(3));
    assert_eq!(second_page["pagination"]["hasMore"], json!(false));
    let second_ids: Vec<_> = second_page["experiments"]
        .as_array()
        .ok_or("second experiment page must be an array")?
        .iter()
        .map(|entry| entry["id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(second_ids, ["exp-delete"]);

    let (status, detail) = send(&router, Method::GET, "/api/experiments/exp-delete", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["id"], json!("exp-delete"));
    assert_eq!(detail["name"], json!("Delete target"));
    assert_eq!(detail["description"], json!("description for exp-delete"));
    assert_eq!(detail["metadata"], json!({"source":"mounted-route-test"}));
    assert!(detail.get("projectId").is_none());
    assert!(detail.get("organizationId").is_none());

    let (status, review_summary) = send(
        &router,
        Method::GET,
        "/api/experiments/review-summary",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let counts = review_summary["counts"]
        .as_array()
        .ok_or("review summary counts must be an array")?;
    assert_eq!(counts.len(), 2);
    let delete_counts = counts
        .iter()
        .find(|entry| entry["experimentId"] == json!("exp-delete"))
        .ok_or("delete target missing from review summary")?;
    assert_eq!(delete_counts["total"], json!(1));
    assert_eq!(delete_counts["needsReview"], json!(1));
    assert_eq!(delete_counts["reviewed"], json!(0));
    assert_eq!(delete_counts["complete"], json!(0));
    let keep_counts = counts
        .iter()
        .find(|entry| entry["experimentId"] == json!("exp-keep"))
        .ok_or("keep target missing from review summary")?;
    assert_eq!(keep_counts["total"], json!(2));
    assert_eq!(keep_counts["needsReview"], json!(0));
    assert_eq!(keep_counts["reviewed"], json!(1));
    assert_eq!(keep_counts["complete"], json!(1));

    let (status, mismatch) = send(
        &router,
        Method::DELETE,
        &format!("/api/experiments/exp-delete?projectId={FOREIGN_PROJECT_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(mismatch, json!({"error":"Experiment not found"}));
    let still_present: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_experiments WHERE id='exp-delete'")
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(still_present, 1);

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("/api/experiments/exp-delete?organizationId=local&projectId={PROJECT_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted, json!({"success":true}));
    let remaining_experiment: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_experiments WHERE id='exp-delete'")
            .fetch_one(&fx.pool)
            .await?;
    let remaining_result: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_experiment_results WHERE id='result-delete'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(remaining_experiment, 0);
    assert_eq!(remaining_result, 0);

    let (status, missing_detail) =
        send(&router, Method::GET, "/api/experiments/exp-delete", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing_detail["error"],
        json!("Experiment not found: exp-delete")
    );
    let (status, reduced_list) = send(
        &router,
        Method::GET,
        "/api/datasets/dataset-experiments/experiments",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reduced_list["pagination"]["total"], json!(1));
    assert_eq!(reduced_list["experiments"][0]["id"], json!("exp-keep"));
    Ok(())
}
