use super::*;
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, Request, header},
    routing::post,
};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

const MODEL_KEY: &str = "datasetmodel-loopback-key";
const PROJECT_ID: &str = "b2100000-0000-4000-8000-000000000021";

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
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Mounted dataset model', now(), now())",
    )
    .bind(PROJECT_ID)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Clone)]
struct ModelState {
    requests: Arc<Mutex<Vec<Value>>>,
    generated_item_count: usize,
}

struct ModelServer {
    base: String,
    requests: Arc<Mutex<Vec<Value>>>,
    task: JoinHandle<()>,
}

impl ModelServer {
    async fn start() -> TestResult<Self> {
        Self::start_with_generated_item_count(2).await
    }

    async fn start_with_generated_item_count(generated_item_count: usize) -> TestResult<Self> {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/v1/responses", post(complete))
            .with_state(ModelState {
                requests: Arc::clone(&requests),
                generated_item_count,
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            base,
            requests,
            task,
        })
    }

    fn captured(&self) -> Vec<Value> {
        self.requests
            .lock()
            .expect("loopback model request lock")
            .clone()
    }
}

impl Drop for ModelServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn complete(
    State(state): State<ModelState>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> axum::Json<Value> {
    assert_eq!(headers["authorization"], format!("Bearer {MODEL_KEY}"));
    state
        .requests
        .lock()
        .expect("loopback model request lock")
        .push(request.clone());
    let system = request["input"]
        .as_array()
        .and_then(|input| input.first())
        .and_then(|message| message["content"].as_str())
        .unwrap_or_default();
    let structured = if system.contains("test data generation expert") {
        let items = vec![
            json!({"input":"{\"request\":\"refund a duplicate charge\"}","groundTruth":"{\"resolution\":\"refund duplicate\"}"}),
            json!({"input":"{\"request\":\"refund an item returned after the deadline\"}","groundTruth":"{\"resolution\":\"explain return window\"}"}),
        ];
        json!({"items":items.into_iter().take(state.generated_item_count).collect::<Vec<_>>()})
    } else {
        json!({
            "clusters":[{
                "id":"duplicate-charge-misses",
                "label":"duplicate-charge-missed",
                "description":"The failures did not detect that the refund request concerned a duplicate charge.",
                "itemIds":["failed-refund-1"]
            }],
            "proposedTags":[{
                "itemId":"failed-refund-1",
                "tags":["duplicate-charge-missed"],
                "reason":"The input is a duplicate-charge refund and the recorded error says the duplicate charge was not detected."
            }]
        })
    };
    Json(json!({
        "id":"datasetmodel-response",
        "status":"completed",
        "output":[{
            "id":"datasetmodel-message",
            "type":"message",
            "role":"assistant",
            "content":[{"type":"output_text","text":structured.to_string()}]
        }]
    }))
}

async fn create_dataset(router: &Router) -> TestResult<String> {
    let (status, created) = send(
        router,
        Method::POST,
        "/api/datasets",
        Some(json!({
            "name":"Refund support evaluation",
            "description":"Exercise duplicate charges and return-window decisions.",
            "inputSchema":{"type":"object","properties":{"request":{"type":"string"}},"required":["request"]},
            "groundTruthSchema":{"type":"object","properties":{"resolution":{"type":"string"}},"required":["resolution"]}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["id"]
        .as_str()
        .ok_or("dataset creation response has no id")?;
    Ok(id.to_owned())
}

#[tokio::test]
async fn generate_items_returns_structured_schema_fitting_output_without_implicitly_storing_items()
-> TestResult {
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let model = ModelServer::start().await?;
        run_with_provider(&model.base, MODEL_KEY).await?;
        let requests = model.captured();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["model"], "fixture-dataset-model");
        assert_eq!(requests[0]["text"]["format"]["type"], "json_schema");
        assert_eq!(
            requests[0]["text"]["format"]["schema"]["properties"]["items"]["type"],
            "array"
        );
        let request_text = requests[0].to_string();
        for evidence in [
            "Refund support evaluation",
            "duplicate-charge refunds and late returns",
            "support bot",
            "lookup_order",
            "Input schema",
            "Ground truth schema",
        ] {
            assert!(
                request_text.contains(evidence),
                "provider request omitted {evidence}: {request_text}"
            );
        }
        return Ok(());
    }
    let fx = fixture().await?;
    seed_project(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let dataset_id = create_dataset(&router).await?;

    let (status, generated) = send(
        &router,
        Method::POST,
        &format!("/api/datasets/{dataset_id}/generate-items"),
        Some(json!({
            "modelId":"openai/fixture-dataset-model",
            "prompt":"Cover duplicate-charge refunds and late returns.",
            "count":2,
            "agentContext":{"description":"support bot","instructions":"Give policy-grounded resolutions.","tools":["lookup_order"]}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{generated}");
    assert_eq!(generated["items"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        generated["items"][0]["input"],
        json!({"request":"refund a duplicate charge"})
    );
    assert_eq!(
        generated["items"][0]["groundTruth"],
        json!({"resolution":"refund duplicate"})
    );
    assert_eq!(
        generated["items"][1]["input"],
        json!({"request":"refund an item returned after the deadline"})
    );

    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_dataset_items WHERE \"datasetId\"=$1 AND \"validTo\" IS NULL AND NOT \"isDeleted\"",
    )
    .bind(&dataset_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        count, 0,
        "generation is review-only and must not write dataset rows"
    );

    let (status, stored) = send(
        &router,
        Method::POST,
        &format!("/api/datasets/{dataset_id}/items"),
        Some(json!({
            "externalId":"reviewed-generated-refund-case",
            "input":generated["items"][0]["input"],
            "groundTruth":generated["items"][0]["groundTruth"]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["input"], generated["items"][0]["input"]);
    assert_eq!(stored["groundTruth"], generated["items"][0]["groundTruth"]);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_dataset_items WHERE \"datasetId\"=$1 AND \"validTo\" IS NULL AND NOT \"isDeleted\"",
    )
    .bind(&dataset_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
async fn generate_items_rejects_provider_output_shorter_than_requested_count() -> TestResult {
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let model = ModelServer::start_with_generated_item_count(1).await?;
        run_with_provider(&model.base, MODEL_KEY).await?;
        let requests = model.captured();
        assert_eq!(requests.len(), 1);
        // OpenAI strict schemas cannot carry `minItems`/`maxItems`, so the exact
        // requested count reaches the model as a description note instead.
        assert_eq!(
            requests[0]["text"]["format"]["schema"]["properties"]["items"]["description"],
            "exact length 2"
        );
        return Ok(());
    }

    let fx = fixture().await?;
    seed_project(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let dataset_id = create_dataset(&router).await?;

    let (status, response) = send(
        &router,
        Method::POST,
        &format!("/api/datasets/{dataset_id}/generate-items"),
        Some(json!({
            "modelId":"openai/fixture-dataset-model",
            "prompt":"Cover duplicate-charge refunds and late returns.",
            "count":2
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{response}");
    assert_eq!(
        response["error"],
        "Structured output validation failed: - items: Too small: expected array to have >=2 items"
    );
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_dataset_items WHERE \"datasetId\"=$1")
            .bind(&dataset_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(count, 0, "rejected generation must not write dataset rows");
    Ok(())
}

#[tokio::test]
async fn cluster_failures_returns_structured_evidence_based_groups_without_mutating_dataset_storage()
-> TestResult {
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let model = ModelServer::start().await?;
        run_with_provider(&model.base, MODEL_KEY).await?;
        let requests = model.captured();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["model"], "fixture-dataset-model");
        assert_eq!(requests[0]["text"]["format"]["type"], "json_schema");
        assert_eq!(
            requests[0]["text"]["format"]["schema"]["properties"]["clusters"]["type"],
            "array"
        );
        let request_text = requests[0].to_string();
        for evidence in [
            "duplicate charge",
            "duplicate charge was not detected",
            "accuracy",
            "billing",
            "concrete root-cause tags",
        ] {
            assert!(
                request_text.contains(evidence),
                "provider request omitted {evidence}: {request_text}"
            );
        }
        return Ok(());
    }
    let fx = fixture().await?;
    seed_project(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let dataset_id = create_dataset(&router).await?;
    let (status, item) = send(
        &router,
        Method::POST,
        &format!("/api/datasets/{dataset_id}/items"),
        Some(json!({
            "externalId":"failed-refund-1",
            "input":{"request":"refund a duplicate charge"},
            "groundTruth":{"resolution":"refund duplicate"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{item}");

    let (status, result) = send(
        &router,
        Method::POST,
        "/api/datasets/cluster-failures",
        Some(json!({
            "modelId":"openai/fixture-dataset-model",
            "items":[{
                "id":"failed-refund-1",
                "input":{"request":"refund a duplicate charge"},
                "output":{"resolution":"issued a second refund"},
                "error":"The duplicate charge was not detected",
                "scores":{"accuracy":0.1},
                "existingTags":["billing"]
            }],
            "availableTags":["billing","tool-use"],
            "prompt":"Prefer concrete root-cause tags over generic billing labels."
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["clusters"].as_array().map(Vec::len), Some(1));
    assert_eq!(result["clusters"][0]["id"], "duplicate-charge-misses");
    assert_eq!(result["clusters"][0]["label"], "duplicate-charge-missed");
    assert_eq!(result["clusters"][0]["itemIds"], json!(["failed-refund-1"]));
    assert_eq!(result["proposedTags"][0]["itemId"], "failed-refund-1");
    assert_eq!(
        result["proposedTags"][0]["tags"],
        json!(["duplicate-charge-missed"])
    );
    assert!(
        result["proposedTags"][0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("duplicate-charge refund")
                && reason.contains("not detected"))
    );

    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_dataset_items WHERE \"datasetId\"=$1 AND \"validTo\" IS NULL AND NOT \"isDeleted\"",
    )
    .bind(&dataset_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        count, 1,
        "clustering returns recommendations and must not mutate dataset rows"
    );
    Ok(())
}
