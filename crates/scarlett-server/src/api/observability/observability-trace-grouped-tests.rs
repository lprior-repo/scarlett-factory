use super::*;
use crate::units::observability_store::FIXTURE_PROJECT;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

const QUERY: &str = "/api/observability/traces/query";
type TestResult<T> = Result<T, Box<dyn Error>>;

async fn submit(router: &Router, body: &Value, expected: StatusCode) -> TestResult<Value> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(QUERY)
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    let response = timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??;
    response_json(response, expected).await
}

fn selection() -> Value {
    json!({
        "rootSource":"legacy",
        "timeRange":{"from":"2026-02-10T00:00:00Z","to":"2026-02-11T00:00:00Z"},
        "where":{"op":"eq","left":{"path":"environment"},"right":{"literal":"local"}}
    })
}

fn grouped(mut plan: Value) -> Value {
    plan["group"] = json!({"by":["threadId"]});
    plan
}

async fn seed_grouped(
    fx: &Fixture,
    trace_id: &str,
    started: &str,
    environment: &str,
    thread_id: Option<&str>,
) -> TestResult<()> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId","environment","threadId",project_id)
           VALUES ($1,'root','Grouped fixture','agent_run',false,$2::text::timestamp,$2::text::timestamp,$2::text::timestamp,NULL,$3,$4,$5)"#,
    )
    .bind(trace_id)
    .bind(started)
    .bind(environment)
    .bind(thread_id)
    .bind(FIXTURE_PROJECT)
    .execute(&fx.pool)
    .await?;
    Ok(())
}

fn decode_token(token: &str) -> TestResult<Value> {
    let bytes = URL_SAFE_NO_PAD.decode(token)?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn group_ids(body: &Value) -> Result<Vec<&str>, &'static str> {
    body["groups"]
        .as_array()
        .ok_or("groups must be an array")?
        .iter()
        .map(|item| item["threadId"].as_str().ok_or("threadId must be a string"))
        .collect::<Result<Vec<_>, _>>()
}

fn key_names(value: &Value) -> TestResult<Vec<String>> {
    Ok(value
        .as_object()
        .ok_or("must be an object")?
        .keys()
        .map(|key| key.to_owned())
        .collect())
}

#[tokio::test]
async fn grouped_query_deduplicates_and_continues_by_thread_id() -> TestResult<()> {
    let fx = fixture().await?;
    seed_grouped(&fx, "t-c", "2026-02-10T13:00:00", "local", Some("c")).await?;
    seed_grouped(&fx, "t-a1", "2026-02-10T12:00:00", "local", Some("a")).await?;
    seed_grouped(&fx, "t-a2", "2026-02-10T11:00:00", "local", Some("a")).await?;
    seed_grouped(&fx, "t-b", "2026-02-10T10:00:00", "local", Some("b")).await?;
    seed_grouped(&fx, "t-null", "2026-02-10T09:00:00", "local", None).await?;
    seed_grouped(
        &fx,
        "t-prod",
        "2026-02-10T08:00:00",
        "production",
        Some("0"),
    )
    .await?;
    let router = router_for(&fx).await?;
    let plan = grouped(selection());
    let full = submit(&router, &plan, StatusCode::OK).await?;
    assert_eq!(
        full,
        json!({"groups":[{"threadId":"a"},{"threadId":"b"},{"threadId":"c"}],"page":{"next":null}})
    );
    assert_eq!(key_names(&full)?, ["groups", "page"]);
    assert_eq!(key_names(&full["page"])?, ["next"]);
    for item in full["groups"].as_array().ok_or("groups array")? {
        assert_eq!(key_names(item)?, ["threadId"]);
    }

    let mut first = plan.clone();
    first["page"] = json!({"limit":1});
    let page1 = submit(&router, &first, StatusCode::OK).await?;
    assert_eq!(group_ids(&page1)?, ["a"]);
    let token1 = page1["page"]["next"]
        .as_str()
        .ok_or("missing continuation")?;
    let decoded1 = decode_token(token1)?;
    assert_eq!(decoded1["version"], json!(1));
    assert_eq!(decoded1["values"]["result"], json!("groups"));
    assert_eq!(decoded1["values"]["threadId"], json!("a"));

    let mut second = plan.clone();
    second["page"] = json!({"limit":1,"after":token1});
    let page2 = submit(&router, &second, StatusCode::OK).await?;
    assert_eq!(group_ids(&page2)?, ["b"]);
    let token2 = page2["page"]["next"]
        .as_str()
        .ok_or("missing continuation")?;
    assert_eq!(decode_token(token2)?["values"]["threadId"], json!("b"));

    let mut reuse = plan.clone();
    reuse["page"] = json!({"limit":2,"after":token1});
    let page3 = submit(&router, &reuse, StatusCode::OK).await?;
    assert_eq!(group_ids(&page3)?, ["b", "c"]);
    assert_eq!(page3["page"], json!({"next":null}));
    Ok(())
}

#[tokio::test]
async fn grouped_query_empty_pages_and_default_limit_hundred() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let plan = grouped(selection());
    let empty = submit(&router, &plan, StatusCode::OK).await?;
    assert_eq!(empty, json!({"groups":[],"page":{"next":null}}));

    seed_grouped(&fx, "t-only-null", "2026-02-10T10:00:00", "local", None).await?;
    let only_null = submit(&router, &plan, StatusCode::OK).await?;
    assert_eq!(only_null, json!({"groups":[],"page":{"next":null}}));

    for index in 0..101 {
        seed_grouped(
            &fx,
            &format!("t-{index:03}"),
            &format!("2026-02-10T{:02}:00:00", index / 60),
            "local",
            Some(&format!("thread-{index:03}")),
        )
        .await?;
    }
    let full = submit(&router, &plan, StatusCode::OK).await?;
    let ids = group_ids(&full)?;
    assert_eq!(ids.len(), 100);
    assert_eq!(ids.first(), Some(&"thread-000"));
    assert_eq!(ids.last(), Some(&"thread-099"));
    let token = full["page"]["next"]
        .as_str()
        .ok_or("missing continuation")?;
    assert_eq!(
        decode_token(token)?["values"]["threadId"],
        json!("thread-099")
    );
    let mut resume = plan.clone();
    resume["page"] = json!({"after":token});
    let tail = submit(&router, &resume, StatusCode::OK).await?;
    assert_eq!(group_ids(&tail)?, ["thread-100"]);
    assert_eq!(tail["page"], json!({"next":null}));
    Ok(())
}

#[tokio::test]
async fn grouped_cursor_binds_selection_and_rejects_foreign_tokens() -> TestResult<()> {
    let fx = fixture().await?;
    seed_grouped(&fx, "t-1", "2026-02-10T12:00:00", "local", Some("t1")).await?;
    seed_grouped(&fx, "t-2", "2026-02-10T11:00:00", "local", Some("t2")).await?;
    let router = router_for(&fx).await?;
    let plan = grouped(selection());
    let mut first = plan.clone();
    first["page"] = json!({"limit":1});
    let page1 = submit(&router, &first, StatusCode::OK).await?;
    assert_eq!(group_ids(&page1)?, ["t1"]);
    let token = page1["page"]["next"]
        .as_str()
        .ok_or("missing continuation")?
        .to_owned();

    let mut replay = first.clone();
    replay["page"]["after"] = json!(token);
    replay["timeRange"] =
        json!({"from":"2026-02-10T01:00:00+01:00","to":"2026-02-11T01:00:00+01:00"});
    let resumed = submit(&router, &replay, StatusCode::OK).await?;
    assert_eq!(group_ids(&resumed)?, ["t2"]);
    assert_eq!(resumed["page"], json!({"next":null}));

    let mut omitted = replay.clone();
    omitted
        .as_object_mut()
        .ok_or("object root")?
        .remove("rootSource");
    let resumed_omitted = submit(&router, &omitted, StatusCode::OK).await?;
    assert_eq!(group_ids(&resumed_omitted)?, ["t2"]);

    let mut changed = replay.clone();
    changed["where"]["right"]["literal"] = json!("production");
    let conflict = submit(&router, &changed, StatusCode::CONFLICT).await?;
    assert_eq!(conflict["code"], json!("TRACE_QUERY_CURSOR_CONFLICT"));

    let mut junk = first.clone();
    junk["page"] = json!({"limit":1,"after":"not!!a!!token"});
    let malformed = submit(&router, &junk, StatusCode::BAD_REQUEST).await?;
    assert_eq!(malformed["code"], json!("TRACE_QUERY_CURSOR_MALFORMED"));

    let mut traces = selection();
    traces["page"] = json!({"limit":1});
    let traces_page = submit(&router, &traces, StatusCode::OK).await?;
    let traces_token = traces_page["page"]["next"]
        .as_str()
        .ok_or("missing trace continuation")?
        .to_owned();
    let mut crossed = plan.clone();
    crossed["page"] = json!({"limit":1,"after":traces_token});
    let crossed_response = submit(&router, &crossed, StatusCode::CONFLICT).await?;
    assert_eq!(
        crossed_response["code"],
        json!("TRACE_QUERY_CURSOR_CONFLICT")
    );

    let mut empty_after = plan.clone();
    empty_after["page"] = json!({"limit":1,"after":""});
    let empty_response = submit(&router, &empty_after, StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(empty_response["code"], json!("TRACE_QUERY_INVALID"));
    assert_eq!(
        empty_response["issues"][0]["path"],
        json!(["page", "after"])
    );
    Ok(())
}

#[tokio::test]
async fn grouped_query_rejects_conflicting_pagination_shapes() -> TestResult<()> {
    let fx = fixture().await?;
    seed_grouped(&fx, "t-1", "2026-02-10T12:00:00", "local", Some("t1")).await?;
    let router = router_for(&fx).await?;

    let mut ordered = grouped(selection());
    ordered["orderBy"] = json!([{"field":"startedAt","direction":"desc"}]);
    let ordered_response = submit(&router, &ordered, StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(
        ordered_response["issues"],
        json!([{"code":"group_order_not_supported","path":["orderBy"],"message":"Grouped trace queries use fixed threadId ordering"}])
    );

    let mut paginated = grouped(selection());
    paginated["pagination"] = json!({"page":0,"perPage":10});
    let paginated_response = submit(&router, &paginated, StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(
        paginated_response["issues"],
        json!([{"code":"invalid_request","path":["pagination"],"message":"Grouped trace queries do not support page pagination"}])
    );

    let mut both = grouped(selection());
    both["page"] = json!({"limit":1});
    both["pagination"] = json!({"page":0,"perPage":10});
    let both_response = submit(&router, &both, StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(
        both_response["issues"],
        json!([
            {"code":"invalid_request","path":["pagination"],"message":"Trace queries cannot combine keyset and page pagination"},
            {"code":"invalid_request","path":["pagination"],"message":"Grouped trace queries do not support page pagination"}
        ])
    );

    let mut limit_max = grouped(selection());
    limit_max["page"] = json!({"limit":1000});
    let limit_max_response = submit(&router, &limit_max, StatusCode::OK).await?;
    assert_eq!(group_ids(&limit_max_response)?, ["t1"]);

    let mut limit_over = grouped(selection());
    limit_over["page"] = json!({"limit":1001});
    let limit_over_response =
        submit(&router, &limit_over, StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(
        limit_over_response["issues"][0]["path"],
        json!(["page", "limit"])
    );

    let mut limit_string = grouped(selection());
    limit_string["page"] = json!({"limit":"1"});
    let limit_string_response =
        submit(&router, &limit_string, StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(
        limit_string_response["issues"][0]["path"],
        json!(["page", "limit"])
    );
    Ok(())
}

#[tokio::test]
async fn grouped_query_empty_thread_id_round_trips_to_malformed() -> TestResult<()> {
    let fx = fixture().await?;
    seed_grouped(&fx, "t-empty", "2026-02-10T12:00:00", "local", Some("")).await?;
    seed_grouped(&fx, "t-a", "2026-02-10T11:00:00", "local", Some("a")).await?;
    let router = router_for(&fx).await?;
    let mut plan = grouped(selection());
    plan["page"] = json!({"limit":1});
    let first = submit(&router, &plan, StatusCode::OK).await?;
    assert_eq!(group_ids(&first)?, [""]);
    let token = first["page"]["next"]
        .as_str()
        .ok_or("empty-id continuation missing")?;
    assert_eq!(decode_token(token)?["values"]["threadId"], json!(""));
    let mut resume = plan.clone();
    resume["page"] = json!({"limit":1,"after":token});
    let resumed = submit(&router, &resume, StatusCode::BAD_REQUEST).await?;
    assert_eq!(resumed["code"], json!("TRACE_QUERY_CURSOR_MALFORMED"));
    Ok(())
}

#[tokio::test]
async fn grouped_query_budgets_emitted_keys_and_followup_tokens() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let mut plan = grouped(selection());
    plan["page"] = json!({"limit":1});

    seed_grouped(
        &fx,
        "t-emitted",
        "2026-02-10T12:00:00",
        "local",
        Some("emitted"),
    )
    .await?;
    seed_grouped(
        &fx,
        "t-lookahead",
        "2026-02-10T11:00:00",
        "local",
        Some("zzz-lookahead"),
    )
    .await?;
    sqlx::query(
        r#"UPDATE scarlett_ai_spans SET "threadId" = repeat('a', 250000) WHERE "traceId" = 't-emitted'"#,
    )
    .execute(&fx.pool)
    .await?;
    let infeasible = submit(&router, &plan, StatusCode::SERVICE_UNAVAILABLE).await?;
    assert_eq!(infeasible["code"], json!("TRACE_QUERY_RESOURCE_LIMIT"));

    sqlx::query(
        r#"UPDATE scarlett_ai_spans SET "threadId" = repeat('x', 8388609) WHERE "traceId" = 't-emitted'"#,
    )
    .execute(&fx.pool)
    .await?;
    let exhausted = submit(&router, &plan, StatusCode::SERVICE_UNAVAILABLE).await?;
    assert_eq!(exhausted["code"], json!("TRACE_QUERY_RESOURCE_LIMIT"));
    assert!(exhausted.get("groups").is_none());

    sqlx::query(r#"UPDATE scarlett_ai_spans SET "threadId" = 'aaa' WHERE "traceId" = 't-emitted'"#)
        .execute(&fx.pool)
        .await?;
    sqlx::query(
        r#"UPDATE scarlett_ai_spans SET "threadId" = repeat('w', 7000000) WHERE "traceId" = 't-lookahead'"#,
    )
    .execute(&fx.pool)
    .await?;
    let slim = submit(&router, &plan, StatusCode::OK).await?;
    assert_eq!(slim["groups"], json!([{"threadId":"aaa"}]));
    let token = slim["page"]["next"]
        .as_str()
        .ok_or("missing continuation")?;
    assert_eq!(decode_token(token)?["values"]["threadId"], json!("aaa"));
    Ok(())
}
