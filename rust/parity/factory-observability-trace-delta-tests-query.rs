use super::*;

const QUERY: &str = "/api/observability/traces/query";
type TestResult<T> = Result<T, Box<dyn Error>>;

async fn submit(router: &Router, raw: String, expected: StatusCode) -> TestResult<Value> {
    submit_with_type(router, raw, "application/json", expected).await
}

async fn submit_with_type(
    router: &Router,
    raw: String,
    content_type: &str,
    expected: StatusCode,
) -> TestResult<Value> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(QUERY)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(raw))?;
    let response = timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??;
    response_json(response, expected).await
}

fn selection() -> Value {
    json!({"rootSource":"legacy","timeRange":{"from":"2026-02-10T00:00:00Z","to":"2026-02-11T00:00:00Z"}})
}

async fn seed(
    fx: &Fixture,
    id: &str,
    span: &str,
    started: &str,
    completed: bool,
) -> TestResult<()> {
    insert_root(&fx.pool, id, span, started, completed.then_some(started)).await?;
    Ok(())
}

#[tokio::test]
async fn completed_trace_query_pages_each_visible_root_once() -> TestResult<()> {
    let fx = fixture().await?;
    let timestamp = "2026-02-10T11:13:14.123456";
    seed(&fx, "b-equal", "r", timestamp, true).await?;
    seed(&fx, "a-equal", "r", timestamp, true).await?;
    seed(&fx, "0-close", "r", "2026-02-10T11:13:14.123455", true).await?;
    seed(&fx, "d-older", "r", "2026-02-10T11:13:13", true).await?;
    seed(&fx, "pending", "r", "2026-02-10T11:14:00", false).await?;
    seed(&fx, "end-exclusive", "r", "2026-02-11T00:00:00", true).await?;
    seed(&fx, "peer", "r", "2026-02-10T11:14:00", true).await?;
    seed(&fx, "superseded-peer", "older", timestamp, true).await?;
    seed(&fx, "superseded-peer", "winner", timestamp, true).await?;
    seed(&fx, "superseded-pending", "older", timestamp, true).await?;
    seed(&fx, "superseded-pending", "winner", timestamp, false).await?;
    seed(&fx, "superseded-outside", "older", timestamp, true).await?;
    seed(
        &fx,
        "superseded-outside",
        "winner",
        "2026-02-11T00:00:01",
        true,
    )
    .await?;
    sqlx::query(
        r#"UPDATE mastra_ai_spans SET "userId"='peer'
           WHERE "traceId"='peer' OR ("traceId"='superseded-peer' AND "spanId"='winner')"#,
    )
    .execute(&fx.pool)
    .await?;
    let router = router_for(&fx).await?;
    let plan = selection();
    let full = submit(&router, plan.to_string(), StatusCode::OK).await?;
    let expected = full["traces"].as_array().ok_or("traces must be an array")?;
    let ids: Vec<_> = expected.iter().map(|row| row["traceId"].as_str()).collect();
    assert_eq!(
        ids,
        [
            Some("a-equal"),
            Some("b-equal"),
            Some("0-close"),
            Some("d-older")
        ]
    );
    for (i, root) in expected.iter().enumerate() {
        assert_eq!(root["rootSpanId"], "r", "row {i}");
    }
    assert_eq!(expected[0]["startedAt"], "2026-02-10T11:13:14.123Z");
    assert_eq!(expected[2]["startedAt"], "2026-02-10T11:13:14.123Z");
    assert_eq!(expected[2]["createdAt"], "2026-02-10T11:13:14.123Z");
    assert_eq!(expected[2]["endedAt"], "2026-02-10T11:13:14.123Z");
    assert_eq!(full["page"], json!({"next":null}));

    let mut after = Value::Null;
    for (i, trace) in expected.iter().enumerate() {
        let mut page = plan.clone();
        page["page"] = if i == 0 {
            json!({"limit":1})
        } else {
            json!({"limit":1,"after":after})
        };
        let result = submit(&router, page.to_string(), StatusCode::OK).await?;
        assert_eq!(result["traces"], json!([trace]), "row {i}");
        after = result["page"]["next"].clone();
        assert_eq!(after.is_string(), i + 1 < expected.len());
    }
    Ok(())
}

#[tokio::test]
async fn completed_trace_query_cannot_resume_a_different_normalized_selection() -> TestResult<()> {
    let fx = fixture().await?;
    let timestamp = "2026-02-10T11:00:00";
    seed(&fx, "root-1", "local-1", timestamp, true).await?;
    seed(&fx, "root-2", "local-2", timestamp, true).await?;
    let router = router_for(&fx).await?;
    let mut request = selection();
    request["page"] = json!({"limit":1});
    let result = submit(&router, request.to_string(), StatusCode::OK).await?;
    assert_eq!(result["traces"][0]["traceId"], "root-1");
    let cursor = result["page"]["next"]
        .as_str()
        .ok_or("missing continuation")?;
    request["page"] = json!({"limit":2,"after":cursor});
    request["timeRange"]["from"] = json!("2026-02-10T01:00:00+01:00");
    request["orderBy"] = json!([{"field":"startedAt","direction":"desc"}]);
    let resumed = submit(&router, request.to_string(), StatusCode::OK).await?;
    assert_eq!(resumed["traces"][0]["traceId"], "root-2");
    assert_eq!(resumed["page"], json!({"next":null}));
    request["timeRange"]["to"] = json!("2026-02-12T00:00:00Z");
    let rejected = submit(&router, request.to_string(), StatusCode::CONFLICT).await?;
    assert_eq!(rejected["code"], "TRACE_QUERY_CURSOR_CONFLICT");
    Ok(())
}

#[tokio::test]
async fn completed_trace_query_projects_a_real_review() -> TestResult<()> {
    let fx = fixture().await?;
    let started = chrono::Utc::now() - chrono::TimeDelta::seconds(1);
    crate::units::observability_store::record_review(&fx.pool, started, &json!({"approved":true}))
        .await?;
    let router = router_for(&fx).await?;
    let request = json!({
        "rootSource":"legacy",
        "timeRange":{
            "from": (started - chrono::TimeDelta::seconds(1)).to_rfc3339(),
            "to": (chrono::Utc::now() + chrono::TimeDelta::seconds(1)).to_rfc3339()
        },
        "where":{"op":"eq","left":{"path":"environment"},"right":{"literal":"local"}}
    });
    let response = submit(&router, request.to_string(), StatusCode::OK).await?;
    let traces = response["traces"]
        .as_array()
        .ok_or("traces must be an array")?;
    assert_eq!(traces.len(), 1);
    let root = &traces[0];
    assert_eq!(root["name"], "Verification review");
    assert_eq!(root["environment"], "local");
    assert_eq!(root["status"], "success");
    assert_eq!(root["entityId"], "verified-factory");
    assert_eq!(
        root["startedAt"],
        started.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    );
    let mut filtered = request;
    filtered["where"]["right"]["literal"] = json!("production");
    let response = submit(&router, filtered.to_string(), StatusCode::OK).await?;
    assert_eq!(response["traces"], json!([]));
    Ok(())
}

#[tokio::test]
async fn completed_trace_query_fills_only_missing_previews() -> TestResult<()> {
    let fx = fixture().await?;
    let timestamp = "2026-02-10T11:00:00";
    seed(&fx, "preview", "root", timestamp, true).await?;
    sqlx::query(r#"UPDATE mastra_ai_spans SET
        "inputPreview" = '   retained input   ',
        "outputPreview" = NULL,
        "errorPreview" = $2,
        "input" = '"must not replace supplied input"'::jsonb,
        "output" = $1,
        "error" = '"must not replace blank error"'::jsonb
        WHERE "traceId" = 'preview' AND "spanId" = 'root'"#)
        .bind(json!({"messages":[{"role":"user","content":[{"type":"text","text":"  final answer  "}]},{"role":"assistant","content":"not the user preview"}]}))
        .bind("\u{feff}")
        .execute(&fx.pool)
        .await?;
    let router = router_for(&fx).await?;
    let result = submit(&router, selection().to_string(), StatusCode::OK).await?;
    let row = &result["traces"][0];
    assert_eq!(row["traceId"], "preview");
    assert_eq!(row["inputPreview"], "retained input");
    assert_eq!(row["outputPreview"], "final answer");
    assert!(row.get("errorPreview").is_some_and(Value::is_null));
    assert!(row.get("_outputPayload").is_none());
    assert_eq!(row["status"], "error");
    Ok(())
}

#[tokio::test]
async fn completed_trace_query_budgets_emitted_rows_not_lookahead() -> TestResult<()> {
    let fx = fixture().await?;
    seed(&fx, "normal", "root", "2026-02-10T12:00:00", true).await?;
    seed(&fx, "large", "root", "2026-02-10T11:00:00", true).await?;
    sqlx::query(r#"UPDATE mastra_ai_spans SET "output" = CASE WHEN "traceId" = 'normal' THEN '1.0'::jsonb ELSE to_jsonb(repeat('x', 8500000)) END, "environment" = 'local'"#)
        .execute(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let mut plan = selection();
    plan["where"] = json!({"op":"eq","left":{"path":"\u{feff}environment\u{feff}"},"right":{"literal":"local"}});
    plan["page"] = json!({"limit":1});
    let body = submit(&router, plan.to_string(), StatusCode::OK).await?;
    assert_eq!(body["traces"][0]["traceId"], "normal");
    assert_eq!(body["traces"][0]["outputPreview"], "1");
    assert!(body["page"]["next"].is_string());
    plan["page"]["after"] = body["page"]["next"].clone();
    let body = submit(&router, plan.to_string(), StatusCode::SERVICE_UNAVAILABLE).await?;
    assert_eq!(body["code"], "TRACE_QUERY_RESOURCE_LIMIT");
    assert!(body.get("traces").is_none());
    Ok(())
}

#[tokio::test]
async fn completed_trace_query_distinguishes_invalid_input_from_an_unsupported_plan()
-> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let invalid = |body: &Value| assert_eq!(body["code"], "TRACE_QUERY_INVALID");
    for raw in ["{ }", "\n  "] {
        invalid(&submit(&router, raw.to_owned(), StatusCode::UNPROCESSABLE_ENTITY).await?);
    }
    invalid(
        &submit_with_type(
            &router,
            selection().to_string(),
            "text/plain",
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await?,
    );
    let malformed = submit(&router, "{".to_owned(), StatusCode::BAD_REQUEST).await?;
    assert_eq!(malformed["issues"][0]["field"], "body");

    let mut plan = selection();
    plan["where"] = json!({"op":"and","args":[
        {"op":"eq","left":{"path":"environment"},"right":{"literal":"local"}},
        {"op":"eq","left":{"path":"environment"},"right":{"literal":"production"}}
    ]});
    let unsupported = submit(&router, plan.to_string(), StatusCode::NOT_IMPLEMENTED).await?;
    assert_eq!(unsupported["code"], "TRACE_QUERY_UNSUPPORTED");
    plan["where"]["args"][1]["left"]["path"] = json!("unknownField");
    let rejected = submit(&router, plan.to_string(), StatusCode::UNPROCESSABLE_ENTITY).await?;
    invalid(&rejected);
    assert_eq!(
        rejected["issues"],
        json!([{"code":"field_not_allowed", "path":["where", "args", 1, "left", "path"],
               "message":"The predicate field is not allowed here"}])
    );
    plan["where"]["args"][0] = json!({"op":"not","arg":plan["where"]["args"][1]});
    let rejected = submit(&router, plan.to_string(), StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(
        rejected["issues"][0]["path"],
        json!(["where", "args", 0, "arg", "left", "path"])
    );
    assert_eq!(
        rejected["issues"][1]["path"],
        json!(["where", "args", 1, "left", "path"])
    );

    let mut invalid_range = selection();
    invalid_range["timeRange"]["from"] = json!("not a timestamp");
    let rejected = submit(
        &router,
        invalid_range.to_string(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
    assert_eq!(rejected["issues"][0]["path"], json!(["timeRange", "from"]));
    let mut invalid_page = selection();
    invalid_page["page"] = Value::Null;
    let rejected = submit(
        &router,
        invalid_page.to_string(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
    assert_eq!(rejected["issues"][0]["path"], json!(["page"]));
    let mut short_range = selection();
    short_range["timeRange"] =
        json!({"from":"2026-02-10T00:00:00.000100Z","to":"2026-02-10T00:00:00.000900Z"});
    let rejected = submit(
        &router,
        short_range.to_string(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
    assert_eq!(rejected["issues"][0]["code"], "invalid_time_range");
    Ok(())
}

#[tokio::test]
async fn completed_trace_query_does_not_widen_malformed_predicates() -> TestResult<()> {
    let fx = fixture().await?;
    seed(
        &fx,
        "visible-only-unfiltered",
        "root",
        "2026-02-10T07:00:00",
        true,
    )
    .await?;
    let router = router_for(&fx).await?;
    let equal = json!({"op":"eq","left":{"path":"environment"},"right":{"literal":"local"}});
    for where_clause in [
        json!({"op":"not","arg":null}),
        json!({"op":"and","args":[{"op":"unknown"}, equal]}),
        json!({"op":"and","args":[]}),
        json!({"op":"eq","left":{"path":"environment","literal":"local"},"right":{"literal":"local"}}),
    ] {
        let mut plan = selection();
        plan["where"] = where_clause;
        let body = submit(&router, plan.to_string(), StatusCode::UNPROCESSABLE_ENTITY).await?;
        assert_eq!(body["code"], "TRACE_QUERY_INVALID");
        assert!(body.get("traces").is_none());
    }
    let mut plan = selection();
    plan["where"] = json!({"op":"and","args":vec![equal; 100]});
    let body = submit(&router, plan.to_string(), StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(body["issues"][0]["path"], json!(["where", "args", 99]));

    let mut plan = selection();
    plan["where"] = json!({"spans":{"some":{"op":"exists","path":"spanId"}}});
    let body = submit(&router, plan.to_string(), StatusCode::NOT_IMPLEMENTED).await?;
    assert_eq!(body["code"], "TRACE_QUERY_UNSUPPORTED");
    Ok(())
}
