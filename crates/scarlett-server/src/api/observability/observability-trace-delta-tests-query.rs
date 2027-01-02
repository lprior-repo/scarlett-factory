use super::*;
use crate::units::observability_store::FIXTURE_PROJECT;

#[path = "observability-trace-delta-tests-post.rs"]
mod post;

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
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(QUERY)
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::ORIGIN, "http://localhost")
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
        r#"UPDATE scarlett_ai_spans SET "userId"='peer'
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
async fn completed_trace_query_offset_pages_totals_and_window_match_keyset_order() -> TestResult<()>
{
    let fx = fixture().await?;
    seed(&fx, "off-12", "r", "2026-02-10T12:00:00", true).await?;
    seed(&fx, "off-10", "r", "2026-02-10T11:00:00.000001", true).await?;
    seed(&fx, "off-11", "r", "2026-02-10T11:00:00.000001", true).await?;
    seed(&fx, "off-09", "r", "2026-02-10T11:00:00.000000", true).await?;
    seed(&fx, "pending", "r", "2026-02-10T13:00:00", false).await?;
    seed(&fx, "outside", "r", "2026-02-11T00:00:00", true).await?;
    let router = router_for(&fx).await?;
    let mut request = selection();

    request["pagination"] = json!({"page": 0, "perPage": 2});
    let first = submit(&router, request.to_string(), StatusCode::OK).await?;
    assert_eq!(first["pagination"]["total"], json!(4));
    assert_eq!(first["pagination"]["page"], json!(0));
    assert_eq!(first["pagination"]["perPage"], json!(2));
    assert_eq!(first["pagination"]["hasMore"], json!(true));
    assert_eq!(trace_ids(&first), [Some("off-12"), Some("off-10")]);
    assert!(first.get("page").is_none());

    request["pagination"] = json!({"page": 1, "perPage": 2});
    let second = submit(&router, request.to_string(), StatusCode::OK).await?;
    assert_eq!(second["pagination"]["total"], json!(4));
    assert_eq!(second["pagination"]["hasMore"], json!(false));
    assert_eq!(trace_ids(&second), [Some("off-11"), Some("off-09")]);

    request["pagination"] = json!({"page": 5, "perPage": 2});
    let beyond = submit(&router, request.to_string(), StatusCode::OK).await?;
    assert_eq!(beyond["pagination"]["total"], json!(4));
    assert_eq!(beyond["pagination"]["hasMore"], json!(false));
    assert_eq!(beyond["traces"].as_array().map(Vec::len), Some(0));
    let overflow = submit(&router, r#"{"rootSource":"legacy","timeRange":{"from":"2026-02-10T00:00:00Z","to":"2026-02-11T00:00:00Z"},"pagination":{"page":[[1e400]]}}"#.to_owned(), StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(overflow["code"], "TRACE_QUERY_INVALID");
    assert_eq!(overflow["issues"][0]["path"], json!(["pagination", "page"]));
    Ok(())
}

#[tokio::test]
async fn completed_trace_query_cannot_resume_a_different_normalized_selection() -> TestResult<()> {
    let fx = fixture().await?;
    let timestamp = "2026-02-10T11:00:00";
    seed(&fx, "root-1", "local-1", timestamp, true).await?;
    seed(&fx, "root-2", "local-2", timestamp, true).await?;
    seed(&fx, "root-0-foreign", "foreign", timestamp, true).await?;
    sqlx::query(r#"UPDATE scarlett_ai_spans SET project_id = '11111111-1111-1111-1111-111111111111'::uuid WHERE "traceId" = 'root-0-foreign'"#)
        .execute(&fx.pool)
        .await?;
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
    crate::units::observability_store::record_review_for(
        &fx.pool,
        FIXTURE_PROJECT,
        "local",
        "local",
        started,
        &json!({"approved":true}),
    )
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
    sqlx::query(r#"UPDATE scarlett_ai_spans SET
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
    sqlx::query(r#"UPDATE scarlett_ai_spans SET "output" = CASE WHEN "traceId" = 'normal' THEN '1.0'::jsonb ELSE to_jsonb(repeat('x', 8500000)) END, "environment" = 'local'"#)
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
    let contradictory = submit(&router, plan.to_string(), StatusCode::OK).await?;
    assert_eq!(contradictory["traces"], json!([]));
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

    let mut aggregated = selection();
    aggregated["rootSource"] = json!("aggregated");
    let refused = submit(&router, aggregated.to_string(), StatusCode::NOT_IMPLEMENTED).await?;
    assert_eq!(
        refused,
        json!({
            "code":"TRACE_QUERY_UNSUPPORTED",
            "message":"Aggregated trace roots are not supported by this server"
        })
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
        json!({"spans":{"some":{"op":"exists","path":"name"},"none":{"op":"exists","path":"name"}}}),
        json!({"spans":{"some":{"op":"exists","path":"name","unexpected":true}}}),
        json!({"spans":{"some":{"op":"in","value":{"path":"model"},"set":vec!["m";101]}}}),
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
    let rejected = submit(&router, plan.to_string(), StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(rejected["code"], "TRACE_QUERY_INVALID");
    assert_eq!(
        rejected["issues"],
        json!([{"code":"field_not_allowed", "path":["where", "spans", "some", "path"],
               "message":"The predicate field is not allowed here"}])
    );

    let mut plan = selection();
    plan["where"] = json!({"spans":{"some":{"op":"eq","left":{"path":"name"},"right":{"literal":"Chat Span"}}}});
    let body = submit(&router, plan.to_string(), StatusCode::OK).await?;
    assert_eq!(body["traces"], json!([]));
    Ok(())
}

async fn seed_child(
    fx: &Fixture,
    trace_id: &str,
    span_id: &str,
    parent_id: &str,
    started: &str,
    ended: Option<&str>,
    name: &str,
    model: Option<&str>,
    attributes: Option<Value>,
    error: Option<Value>,
    user_id: Option<&str>,
) -> TestResult<()> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",
              model,attributes,error,"userId",project_id)
           VALUES ($1,$2,$3,'span',false,$4::text::timestamp,$5::text::timestamp,$4::text::timestamp,$6,
              $7,$8,$9,$10,$11)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(name)
    .bind(started)
    .bind(ended)
    .bind(parent_id)
    .bind(model)
    .bind(attributes)
    .bind(error)
    .bind(user_id)
    .bind(FIXTURE_PROJECT)
    .execute(&fx.pool)
    .await?;
    Ok(())
}

fn where_json(value: Value) -> Value {
    let mut plan = selection();
    plan["where"] = value;
    plan
}

fn trace_ids(traces: &Value) -> Vec<Option<&str>> {
    traces["traces"]
        .as_array()
        .expect("traces array")
        .iter()
        .map(|row| row["traceId"].as_str())
        .collect()
}

#[tokio::test]
async fn completed_trace_query_filters_by_same_span_relations() -> TestResult<()> {
    let fx = fixture().await?;
    let day = "2026-02-10";
    seed(&fx, "rel-match", "root-m", &format!("{day}T12:00:00"), true).await?;
    seed_child(
        &fx,
        "rel-match",
        "c1",
        "root-m",
        &format!("{day}T12:00:01"),
        None,
        "Chat Span",
        Some("gpt-4"),
        None,
        None,
        None,
    )
    .await?;
    seed_child(
        &fx,
        "rel-match",
        "c2",
        "root-m",
        &format!("{day}T12:00:03"),
        None,
        "Other Span",
        Some("m2"),
        None,
        None,
        None,
    )
    .await?;
    seed(
        &fx,
        "rel-two-somes",
        "root-ts",
        &format!("{day}T11:00:00"),
        true,
    )
    .await?;
    seed_child(
        &fx,
        "rel-two-somes",
        "t1",
        "root-ts",
        &format!("{day}T11:00:01"),
        None,
        "TwinA",
        Some("m9"),
        None,
        None,
        None,
    )
    .await?;
    seed_child(
        &fx,
        "rel-two-somes",
        "t2",
        "root-ts",
        &format!("{day}T11:00:02"),
        None,
        "TwinB",
        Some("m2"),
        None,
        None,
        None,
    )
    .await?;
    seed(&fx, "rel-conj", "root-c", &format!("{day}T10:00:00"), true).await?;
    seed_child(
        &fx,
        "rel-conj",
        "j1",
        "root-c",
        &format!("{day}T10:00:01"),
        None,
        "Conj",
        Some("m1"),
        None,
        None,
        None,
    )
    .await?;
    seed_child(
        &fx,
        "rel-conj",
        "j2",
        "root-c",
        &format!("{day}T10:00:02"),
        None,
        "Conj",
        Some("m2"),
        None,
        None,
        None,
    )
    .await?;
    seed(
        &fx,
        "rel-none-match",
        "root-n",
        &format!("{day}T09:00:00"),
        true,
    )
    .await?;
    seed_child(
        &fx,
        "rel-none-match",
        "n1",
        "root-n",
        &format!("{day}T09:00:01"),
        None,
        "Err",
        None,
        None,
        Some(json!({"message":"boom"})),
        None,
    )
    .await?;
    seed(
        &fx,
        "rel-pending",
        "root-p",
        &format!("{day}T13:00:00"),
        true,
    )
    .await?;
    seed_child(
        &fx,
        "rel-pending",
        "p1",
        "root-p",
        "2026-02-12T00:00:00",
        None,
        "Future",
        None,
        None,
        None,
        None,
    )
    .await?;
    seed(
        &fx,
        "rel-foreign",
        "root-f",
        &format!("{day}T08:00:00"),
        true,
    )
    .await?;
    seed_child(
        &fx,
        "rel-foreign",
        "f1",
        "root-f",
        &format!("{day}T08:00:01"),
        None,
        "Chat Span",
        None,
        None,
        None,
        Some("foreign"),
    )
    .await?;
    let router = router_for(&fx).await?;

    let full = submit(&router, where_json(json!({"spans":{"some":{"op":"eq","left":{"path":"name"},"right":{"literal":"Chat Span"}}}})).to_string(), StatusCode::OK).await?;
    assert_eq!(trace_ids(&full), [Some("rel-match")]);
    assert_eq!(full["traces"][0]["rootSpanId"], "root-m");

    let none_errors = submit(&router, where_json(json!({"spans":{"none":{"op":"eq","left":{"path":"status"},"right":{"literal":"error"}}}})).to_string(), StatusCode::OK).await?;
    assert_eq!(
        trace_ids(&none_errors),
        [
            Some("rel-pending"),
            Some("rel-match"),
            Some("rel-two-somes"),
            Some("rel-conj"),
            Some("rel-foreign")
        ]
    );

    // The children themselves must never appear as roots, even when the
    // final OR branch directly matches a pending, out-of-window child.
    let disjunction = submit(
        &router,
        where_json(json!({"op":"or","args":[
            {"spans":{"some":{"op":"eq","left":{"path":"name"},"right":{"literal":"Chat Span"}}}},
            {"spans":{"some":{"op":"eq","left":{"path":"name"},"right":{"literal":"Future"}}}}
        ]}))
        .to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        trace_ids(&disjunction),
        [Some("rel-pending"), Some("rel-match")]
    );
    assert_eq!(disjunction["traces"][0]["rootSpanId"], "root-p");

    let two_somes = submit(
        &router,
        where_json(json!({"op":"and","args":[
            {"spans":{"some":{"op":"eq","left":{"path":"name"},"right":{"literal":"TwinA"}}}},
            {"spans":{"some":{"op":"eq","left":{"path":"model"},"right":{"literal":"m2"}}}}
        ]}))
        .to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(trace_ids(&two_somes), [Some("rel-two-somes")]);

    let same_span_conj = submit(
        &router,
        where_json(json!({"spans":{"some":{"op":"and","args":[
            {"op":"eq","left":{"path":"name"},"right":{"literal":"Conj"}},
            {"op":"eq","left":{"path":"model"},"right":{"literal":"m1"}}
        ]}}}))
        .to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(trace_ids(&same_span_conj), [Some("rel-conj")]);

    let no_single_span = submit(
        &router,
        where_json(json!({"spans":{"some":{"op":"and","args":[
            {"op":"eq","left":{"path":"name"},"right":{"literal":"Conj"}},
            {"op":"eq","left":{"path":"model"},"right":{"literal":"m9"}}
        ]}}}))
        .to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(trace_ids(&no_single_span), []);

    let membership = submit(
        &router,
        where_json(
            json!({"spans":{"some":{"op":"in","value":{"path":"model"},"set":["gpt-4","m2"]}}}),
        )
        .to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        trace_ids(&membership),
        [Some("rel-match"), Some("rel-two-somes"), Some("rel-conj")]
    );

    let with_errors = submit(
        &router,
        where_json(json!({"spans":{"some":{"op":"exists","path":"error"}}})).to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(trace_ids(&with_errors), [Some("rel-none-match")]);

    let without_errors = submit(
        &router,
        where_json(json!({"op":"not","arg":{"spans":{"some":{"op":"exists","path":"error"}}}}))
            .to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        trace_ids(&without_errors),
        [
            Some("rel-pending"),
            Some("rel-match"),
            Some("rel-two-somes"),
            Some("rel-conj"),
            Some("rel-foreign")
        ]
    );
    Ok(())
}

#[tokio::test]
async fn completed_trace_query_span_relation_resolves_columns_and_derived_status() -> TestResult<()>
{
    let fx = fixture().await?;
    seed(&fx, "prec", "root-pr", "2026-02-10T10:00:00", true).await?;
    seed_child(
        &fx,
        "prec",
        "c1",
        "root-pr",
        "2026-02-10T10:00:01",
        None,
        "One",
        Some("col-model"),
        Some(json!({"model":"attr-model"})),
        None,
        None,
    )
    .await?;
    seed_child(
        &fx,
        "prec",
        "c2",
        "root-pr",
        "2026-02-10T10:00:02",
        None,
        "Two",
        None,
        Some(json!({"model":42})),
        None,
        None,
    )
    .await?;
    seed_child(
        &fx,
        "prec",
        "c3",
        "root-pr",
        "2026-02-10T10:00:03",
        None,
        "Three",
        None,
        Some(json!({"model":"attr-only"})),
        None,
        None,
    )
    .await?;
    seed_child(
        &fx,
        "prec",
        "c4",
        "root-pr",
        "2026-02-10T10:00:04",
        None,
        "Four",
        None,
        None,
        Some(json!({"message":"boom"})),
        None,
    )
    .await?;
    let router = router_for(&fx).await?;
    let model_eq = |literal: Value| {
        where_json(
            json!({"spans":{"some":{"op":"eq","left":{"path":"model"},"right":{"literal":literal}}}}),
        )
    };
    let column_wins = submit(
        &router,
        model_eq(json!("col-model")).to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(trace_ids(&column_wins), [Some("prec")]);
    let attributes_lose = submit(
        &router,
        model_eq(json!("attr-model")).to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(trace_ids(&attributes_lose), []);
    let attributes_fallback = submit(
        &router,
        model_eq(json!("attr-only")).to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(trace_ids(&attributes_fallback), [Some("prec")]);
    let model_exists = submit(
        &router,
        where_json(json!({"spans":{"some":{"op":"exists","path":"model"}}})).to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(trace_ids(&model_exists), [Some("prec")]);
    let model_ne = submit(
        &router,
        where_json(
            json!({"spans":{"some":{"op":"ne","left":{"path":"model"},"right":{"literal":"zzz"}}}}),
        )
        .to_string(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(trace_ids(&model_ne), [Some("prec")]);
    let error_status = submit(&router, where_json(json!({"spans":{"some":{"op":"eq","left":{"path":"status"},"right":{"literal":"error"}}}})).to_string(), StatusCode::OK).await?;
    assert_eq!(trace_ids(&error_status), [Some("prec")]);
    Ok(())
}

#[tokio::test]
async fn completed_trace_query_relation_cursor_stays_keyset_correct() -> TestResult<()> {
    let fx = fixture().await?;
    let day = "2026-02-10";
    seed(
        &fx,
        "pg-a",
        "root-a",
        &format!("{day}T12:00:00.000456"),
        true,
    )
    .await?;
    seed_child(
        &fx,
        "pg-a",
        "x2",
        "root-a",
        &format!("{day}T12:00:01"),
        None,
        "Chat Span",
        None,
        None,
        None,
        None,
    )
    .await?;
    seed(
        &fx,
        "pg-b",
        "root-b",
        &format!("{day}T12:00:00.000123"),
        true,
    )
    .await?;
    seed_child(
        &fx,
        "pg-b",
        "x1",
        "root-b",
        &format!("{day}T12:00:01"),
        None,
        "Chat Span",
        None,
        None,
        None,
        None,
    )
    .await?;
    seed(&fx, "pg-c", "root-c", &format!("{day}T11:00:00"), true).await?;
    seed_child(
        &fx,
        "pg-c",
        "x3",
        "root-c",
        &format!("{day}T11:00:01"),
        None,
        "Chat Span",
        None,
        None,
        None,
        None,
    )
    .await?;
    seed(&fx, "pg-x", "root-x", &format!("{day}T11:30:00"), true).await?;
    seed_child(
        &fx,
        "pg-x",
        "y1",
        "root-x",
        &format!("{day}T11:30:01"),
        None,
        "Other",
        None,
        None,
        None,
        None,
    )
    .await?;
    let router = router_for(&fx).await?;
    let plan = where_json(
        json!({"spans":{"some":{"op":"eq","left":{"path":"name"},"right":{"literal":"Chat Span"}}}}),
    );
    let full = submit(&router, plan.to_string(), StatusCode::OK).await?;
    assert_eq!(trace_ids(&full), [Some("pg-a"), Some("pg-b"), Some("pg-c")]);
    assert_eq!(full["traces"][0]["startedAt"], "2026-02-10T12:00:00.000Z");
    assert_eq!(full["page"], json!({"next":null}));

    let mut after = Value::Null;
    let mut chained: Vec<Value> = Vec::new();
    for _ in 0..3 {
        let mut page = plan.clone();
        page["page"] = if after.is_null() {
            json!({"limit":1})
        } else {
            json!({"limit":1,"after":after})
        };
        let result = submit(&router, page.to_string(), StatusCode::OK).await?;
        assert_eq!(result["traces"].as_array().map(Vec::len), Some(1));
        chained.push(result["traces"][0].clone());
        after = result["page"]["next"].clone();
    }
    assert!(after.is_null(), "final page must not continue");
    let full_rows = full["traces"].as_array().ok_or("traces array")?;
    assert_eq!(chained.len(), full_rows.len());
    for (index, row) in chained.iter().enumerate() {
        assert_eq!(row, &full_rows[index], "chained row {index}");
    }

    let mut resume = plan.clone();
    resume["page"] = json!({"limit":2});
    let first = submit(&router, resume.to_string(), StatusCode::OK).await?;
    assert_eq!(trace_ids(&first), [Some("pg-a"), Some("pg-b")]);
    let cursor = first["page"]["next"]
        .as_str()
        .ok_or("missing continuation")?;
    let mut resumed = plan.clone();
    resumed["page"] = json!({"limit":1,"after":cursor});
    let second = submit(&router, resumed.to_string(), StatusCode::OK).await?;
    assert_eq!(trace_ids(&second), [Some("pg-c")]);
    assert_eq!(second["page"], json!({"next":null}));

    let mut template = plan.clone();
    template["where"]["spans"]["some"]["left"]["path"] = json!("${name}");
    let template_page = submit(&router, template.to_string(), StatusCode::OK).await?;
    assert_eq!(
        trace_ids(&template_page),
        [Some("pg-a"), Some("pg-b"), Some("pg-c")]
    );
    template["page"] = json!({"limit":1,"after":cursor});
    let template_resumed = submit(&router, template.to_string(), StatusCode::OK).await?;
    assert_eq!(trace_ids(&template_resumed), [Some("pg-c")]);

    let mut conflicting = plan.clone();
    conflicting["where"]["spans"]["some"]["right"]["literal"] = json!("Other");
    conflicting["page"] = json!({"limit":1,"after":cursor});
    let conflict = submit(&router, conflicting.to_string(), StatusCode::CONFLICT).await?;
    assert_eq!(conflict["code"], "TRACE_QUERY_CURSOR_CONFLICT");

    let mut quantifier_flipped = plan.clone();
    quantifier_flipped["where"]["spans"] =
        json!({"none":{"op":"eq","left":{"path":"name"},"right":{"literal":"Chat Span"}}});
    quantifier_flipped["page"] = json!({"limit":1,"after":cursor});
    let flipped = submit(
        &router,
        quantifier_flipped.to_string(),
        StatusCode::CONFLICT,
    )
    .await?;
    assert_eq!(flipped["code"], "TRACE_QUERY_CURSOR_CONFLICT");
    Ok(())
}
