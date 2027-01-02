use super::*;
use axum::{
    body::{Body, to_bytes},
    http::{Request, header},
};
use tower::ServiceExt as _;

const DATASET_ID: &str = "mounted-dataset-generation";
const INVALID_MODEL: &str = "Attempted to parse provider/model";
const PROJECT_ID: &str = "b2100000-0000-4000-8000-000000000001";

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

async fn seed_project(pool: &sqlx::PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Mounted dataset generation', now(), now())",
    )
    .bind(PROJECT_ID)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_dataset(pool: &sqlx::PgPool, id: &str) -> TestResult {
    crate::units::datasets::ensure_schema(pool)
        .await
        .map_err(|error| -> Box<dyn std::error::Error> { error })?;
    sqlx::query(
        r#"INSERT INTO scarlett_datasets (id,name,version,"organizationId","projectId","createdAt","updatedAt")
           VALUES ($1,$2,0,'local',$3,now(),now())"#,
    )
    .bind(id)
    .bind(format!("{id} dataset"))
    .bind(PROJECT_ID)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn dataset_generate_items_is_mounted_and_validates_dataset_and_model_inputs() -> TestResult {
    let fx = fixture().await?;
    seed_project(&fx.pool).await?;
    seed_dataset(&fx.pool, DATASET_ID).await?;
    let router = router_for(&fx).await?;

    let (status, missing) = send(
        &router,
        Method::POST,
        &format!("/api/datasets/{DATASET_ID}/generate-items"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    assert_eq!(missing["error"], "Invalid request body");
    assert_eq!(missing["issues"][0]["field"], "modelId");
    assert_eq!(missing["issues"][1]["field"], "prompt");

    for (body, field, message) in [
        (
            json!({"modelId":"unused/model","prompt":"refund edge cases","count":0}),
            "count",
            "Too small: expected number to be >=1",
        ),
        (
            json!({"modelId":"unused/model","prompt":"refund edge cases","agentContext":{"description":7}}),
            "agentContext.description",
            "Invalid input: expected string, received number",
        ),
    ] {
        let (status, rejected) = send(
            &router,
            Method::POST,
            &format!("/api/datasets/{DATASET_ID}/generate-items"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
        assert_eq!(rejected["issues"][0]["field"], field);
        assert_eq!(rejected["issues"][0]["message"], message);
    }

    let (status, unknown) = send(
        &router,
        Method::POST,
        "/api/datasets/absent-dataset/generate-items",
        Some(json!({"modelId":"unused/model","prompt":"refund edge cases"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
    assert_eq!(unknown["error"], "Dataset not found");

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/datasets",
        Some(json!({
            "name": "Refund edge cases",
            "description": "Dataset generation route fixture",
            "inputSchema": {"type":"object", "properties":{"request":{"type":"string"}}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let dataset_id = created["id"]
        .as_str()
        .ok_or("dataset creation response has no id")?;

    let (status, rejected_model) = send(
        &router,
        Method::POST,
        &format!("/api/datasets/{dataset_id}/generate-items"),
        Some(json!({
            "modelId":"invalid-model-id",
            "prompt":"refund edge cases",
            "count":2,
            "agentContext":{"description":"support agent","tools":["lookup"]}
        })),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{rejected_model}"
    );
    assert!(
        rejected_model["error"].as_str().is_some_and(
            |error| error.contains("invalid-model-id") && error.contains(INVALID_MODEL)
        )
    );
    Ok(())
}

#[tokio::test]
async fn dataset_cluster_failures_is_mounted_and_checks_item_contract_before_model_dispatch()
-> TestResult {
    let fx = fixture().await?;
    seed_project(&fx.pool).await?;
    let router = router_for(&fx).await?;

    let (status, missing) = send(
        &router,
        Method::POST,
        "/api/datasets/cluster-failures",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    assert_eq!(missing["error"], "Invalid request body");
    assert_eq!(missing["issues"][0]["field"], "modelId");
    assert_eq!(missing["issues"][1]["field"], "items");

    let (status, malformed_item) = send(
        &router,
        Method::POST,
        "/api/datasets/cluster-failures",
        Some(json!({
            "modelId":"unused/model",
            "items":[{"id":17}]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed_item}");
    assert_eq!(malformed_item["issues"][0]["field"], "items.0.id");
    assert_eq!(malformed_item["issues"][1]["field"], "items.0.input");

    let (status, rejected_model) = send(
        &router,
        Method::POST,
        "/api/datasets/cluster-failures",
        Some(json!({
            "modelId":"invalid-model-id",
            "items":[{
                "id":"failed-refund-1",
                "input":{"request":"refund a duplicate charge"},
                "error":"The duplicate charge was not detected",
                "scores":{"accuracy":0.1},
                "existingTags":["billing"]
            }],
            "availableTags":["billing", "tool-use"],
            "prompt":"Prefer specific reusable tags"
        })),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{rejected_model}"
    );
    assert!(
        rejected_model["error"].as_str().is_some_and(
            |error| error.contains("invalid-model-id") && error.contains(INVALID_MODEL)
        )
    );
    Ok(())
}
