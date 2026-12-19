use super::*;

type TestResult = Result<(), Box<dyn Error>>;

const SCORES: &str = "/api/observability/scores";
const LOGS: &str = "/api/observability/logs";
const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";

#[tokio::test]
async fn mounted_score_detail_returns_exact_payload_and_nulls_out_of_scope() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let payload = json!({
        "scoreId": "score-local",
        "organizationId": "local",
        "userId": "local",
        "value": 42
    });
    insert_signal(
        &fx.pool,
        "score",
        "score-local",
        &payload,
        "2026-01-01T10:00:00Z",
    )
    .await?;
    insert_signal(
        &fx.pool,
        "log",
        "log-local",
        &json!({"logId": "log-local"}),
        "2026-01-01T10:00:00Z",
    )
    .await?;
    insert_signal(
        &fx.pool,
        "score",
        "score-foreign-org",
        &json!({
            "scoreId": "score-foreign-org",
            "organizationId": "foreign-org",
            "userId": "local"
        }),
        "2026-01-01T10:00:00Z",
    )
    .await?;
    insert_signal(
        &fx.pool,
        "score",
        "score-foreign-user",
        &json!({
            "scoreId": "score-foreign-user",
            "organizationId": "local",
            "userId": "foreign-user"
        }),
        "2026-01-01T10:00:00Z",
    )
    .await?;

    let (status, body) = get_json(&router, &format!("{SCORES}/score-local")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["score"], payload);

    for id in [
        "log-local",
        "score-foreign-org",
        "score-foreign-user",
        "missing",
    ] {
        let (status, body) = get_json(&router, &format!("{SCORES}/{id}")).await?;
        assert_eq!(status, StatusCode::OK, "{id}");
        assert_eq!(body.get("score"), Some(&Value::Null), "{id}: {body}");
    }

    Ok(())
}

#[tokio::test]
async fn mounted_logs_pagination_validation_rejects_bad_params_and_accepts_boundaries() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_signal(
        &fx.pool,
        "log",
        "log-one",
        &json!({"logId": "one", "level": "warn", "organizationId": "local", "userId": "local"}),
        "2026-01-01T10:00:00Z",
    )
    .await?;
    insert_signal(
        &fx.pool,
        "log",
        "log-two",
        &json!({"logId": "two", "level": "error", "organizationId": "local", "userId": "local"}),
        "2026-01-02T10:00:00Z",
    )
    .await?;

    let (status, body) = get_json(&router, &format!("{LOGS}?page=-1")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid query parameters");
    assert_eq!(
        body["issues"],
        json!([{"field": "page", "message": "Too small: expected number to be >=0"}])
    );

    let (status, body) = get_json(&router, &format!("{LOGS}?perPage=0")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["issues"],
        json!([{"field": "perPage", "message": "Too small: expected number to be >=1"}])
    );

    let (status, body) = get_json(&router, &format!("{LOGS}?perPage=101")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["issues"],
        json!([{"field": "perPage", "message": "Too big: expected number to be <=100"}])
    );

    let (status, body) = get_json(&router, &format!("{LOGS}?perPage=abc")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["issues"],
        json!([{"field": "perPage", "message": "Invalid input: expected number, received NaN"}])
    );

    let (status, body) = get_json(&router, &format!("{LOGS}?entityType=bogus")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["issues"],
        json!([{"field": "entityType", "message": ENTITY_TYPE_ISSUE}])
    );

    let (status, body) = get_json(&router, &format!("{LOGS}?perPage=1")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pagination"]["perPage"], 1);
    assert_eq!(body["logs"].as_array().map(|logs| logs.len()), Some(1));
    let first = &body["logs"][0];
    let (status, second_page) = get_json(&router, &format!("{LOGS}?page=1&perPage=1")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second_page["pagination"]["page"], 1);
    let second = &second_page["logs"][0];
    assert_ne!(first["logId"], second["logId"]);

    let (status, body) = get_json(&router, &format!("{LOGS}?perPage=100")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pagination"]["perPage"], 100);
    assert_eq!(body["logs"], json!([first, second]));
    assert!(matches!(
        (first["logId"].as_str(), second["logId"].as_str()),
        (Some("one"), Some("two")) | (Some("two"), Some("one"))
    ));

    Ok(())
}
