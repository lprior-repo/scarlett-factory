use super::*;

const FIELDS_PATH: &str = "/api/observability/traces/query/fields";
const VALUES_PATH: &str = "/api/observability/traces/query/values";

type DiscoveryResult<T> = Result<T, Box<dyn Error>>;

async fn submit_path(
    router: &Router,
    path: &str,
    raw: String,
    expected: StatusCode,
) -> DiscoveryResult<Value> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(raw))?;
    let response = timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??;
    response_json(response, expected).await
}

fn discovery_body() -> Value {
    json!({
        "timeRange": {"from": "2026-02-10T00:00:00Z", "to": "2026-02-11T00:00:00Z"},
        "predicateScope": "trace",
    })
}

#[tokio::test]
async fn trace_field_discovery_rejects_missing_time_range() -> DiscoveryResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let body = json!({"predicateScope": "trace"});
    let result =
        submit_path(&router, FIELDS_PATH, body.to_string(), StatusCode::UNPROCESSABLE_ENTITY)
            .await?;
    assert_eq!(result["code"], json!("TRACE_QUERY_INVALID"));
    assert_eq!(result["message"], json!("The trace query is invalid"));
    let issues = result["issues"].as_array().ok_or("issues must be an array")?;
    assert!(!issues.is_empty(), "expected at least one issue");
    assert_eq!(issues[0]["code"], json!("invalid_request"));
    assert_eq!(issues[0]["path"], json!(["timeRange"]));
    Ok(())
}

#[tokio::test]
async fn trace_field_discovery_rejects_non_object_body() -> DiscoveryResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let result = submit_path(
        &router,
        FIELDS_PATH,
        "[]".to_owned(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
    assert_eq!(result["code"], json!("TRACE_QUERY_INVALID"));
    let issues = result["issues"].as_array().ok_or("issues must be an array")?;
    assert_eq!(issues[0]["path"], json!([]));
    Ok(())
}

#[tokio::test]
async fn trace_field_discovery_rejects_unrecognized_root_key() -> DiscoveryResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let mut body = discovery_body();
    body["bogus"] = json!(true);
    let result = submit_path(
        &router,
        FIELDS_PATH,
        body.to_string(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
    assert_eq!(result["code"], json!("TRACE_QUERY_INVALID"));
    let issues = result["issues"].as_array().ok_or("issues must be an array")?;
    assert!(
        issues.iter().any(|issue| issue["message"]
            == json!("Unrecognized key: \"bogus\"")),
        "expected unrecognized key issue"
    );
    Ok(())
}

#[tokio::test]
async fn trace_field_discovery_returns_canonical_fields() -> DiscoveryResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let result =
        submit_path(&router, FIELDS_PATH, discovery_body().to_string(), StatusCode::OK).await?;
    let canonical = result["canonicalFields"]
        .as_array()
        .ok_or("canonicalFields must be an array")?;
    assert!(!canonical.is_empty(), "expected canonical fields");
    let paths: Vec<&str> = canonical
        .iter()
        .filter_map(|field| field["path"].as_str())
        .collect();
    assert!(paths.contains(&"entityName"), "expected entityName");
    assert!(paths.contains(&"tags"), "expected tags");
    let tags_field = canonical
        .iter()
        .find(|field| field["path"] == json!("tags"))
        .ok_or("missing tags field")?;
    assert_eq!(tags_field["valueKind"], json!("array"));
    assert_eq!(tags_field["valueSuggestions"], json!(true));
    assert_eq!(result["observedFieldsTruncated"], json!(false));
    Ok(())
}

#[tokio::test]
async fn trace_field_discovery_observes_metadata_string_fields() -> DiscoveryResult<()> {
    let fx = fixture().await?;
    sqlx::query(
        r#"INSERT INTO mastra_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
              "parentSpanId","metadata")
           VALUES ('obs-trace','obs-span','Delta fixture','agent_run',false,
             '2026-02-10T11:13:14'::text::timestamp,'2026-02-10T11:13:14'::text::timestamp,
             '2026-02-10T11:13:14'::text::timestamp,NULL,'{"color":"blue"}'::jsonb)"#,
    )
    .execute(&fx.pool)
    .await?;
    let router = router_for(&fx).await?;
    let result =
        submit_path(&router, FIELDS_PATH, discovery_body().to_string(), StatusCode::OK).await?;
    let observed = result["observedFields"]
        .as_array()
        .ok_or("observedFields must be an array")?;
    assert!(
        observed.iter().any(|field| field["path"] == json!("metadata.color")),
        "expected metadata.color in observed fields"
    );
    Ok(())
}

#[tokio::test]
async fn trace_field_discovery_values_returns_tag_values() -> DiscoveryResult<()> {
    let fx = fixture().await?;
    insert_root_rich(
        &fx.pool,
        "value-trace",
        "value-span",
        "2026-02-10T11:13:14",
        "secret",
        42,
        "release",
        "boom",
    )
    .await?;
    let router = router_for(&fx).await?;
    let mut body = discovery_body();
    body["path"] = json!("tags");
    let result = submit_path(&router, VALUES_PATH, body.to_string(), StatusCode::OK).await?;
    let values = result["values"].as_array().ok_or("values must be an array")?;
    assert!(
        values.iter().any(|entry| entry["value"] == json!("release")),
        "expected release tag value"
    );
    assert_eq!(result["valuesTruncated"], json!(false));
    Ok(())
}

#[tokio::test]
async fn trace_field_discovery_values_rejects_non_suggestion_path() -> DiscoveryResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let mut body = discovery_body();
    body["path"] = json!("traceId");
    let result = submit_path(
        &router,
        VALUES_PATH,
        body.to_string(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
    assert_eq!(result["code"], json!("TRACE_QUERY_INVALID"));
    let issues = result["issues"].as_array().ok_or("issues must be an array")?;
    assert!(
        issues.iter().any(|issue| issue["message"]
            == json!("Value suggestions are not available for this path")),
        "expected suggestion-eligibility issue"
    );
    Ok(())
}