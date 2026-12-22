use super::*;

const DATASET_ID: &str = "mounted-dataset-generation";
const INVALID_MODEL: &str = "Attempted to parse provider/model";

#[tokio::test]
async fn dataset_generate_items_is_mounted_and_validates_dataset_and_model_inputs() -> TestResult {
    let fx = fixture().await?;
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
