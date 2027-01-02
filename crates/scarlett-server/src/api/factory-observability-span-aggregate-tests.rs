use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use serde_json::{Value, json};
use std::error::Error;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt as _;

use super::super::observability_traces::delta_tests::{fixture, router_for};

const PATH: &str = "/api/observability/spans/aggregate";
static REQUESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
type TestResult<T, E = Box<dyn Error>> = std::result::Result<T, E>;

async fn submit(app: &axum::Router, body: Value, expected: StatusCode) -> TestResult<Value> {
    let request = Request::post(PATH)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    let _saturation =
        super::super::observability_score_aggregate_tests::DELIBERATE_ADMISSION_SATURATION
            .read()
            .await;
    let _request = REQUESTS.lock().await;
    let response = timeout(Duration::from_secs(15), app.clone().oneshot(request)).await??;
    let status = response.status();
    let body = to_bytes(response.into_body(), super::sql::BYTE_CAP).await?;
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&body));
    Ok(serde_json::from_slice(&body)?)
}

fn window() -> Value {
    json!({"from":"2026-02-10T00:00:00Z","to":"2026-02-10T00:03:00Z"})
}

async fn seed(pool: &sqlx::PgPool, entries: Value) -> TestResult<()> {
    sqlx::query(r#"
        INSERT INTO public.scarlett_ai_spans
            ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
             "parentSpanId","organizationId","userId",environment,"serviceName","threadId",
             "timeToFirstTokenMs","timeToFirstChunkMs",error,metadata,tags,"source",project_id)
        SELECT id,COALESCE(span,'s'),'Span aggregate fixture','model_generation',false,
            timestamp '2026-02-10 00:00:10' + minute * interval '1 minute',
            timestamp '2026-02-10 00:00:10' + minute * interval '1 minute' + elapsed * interval '1 millisecond',
            timestamp '2026-02-10 00:00:10',parent,org,uid,env,svc,thread,token,chunk,
            CASE WHEN failed THEN '{"message":"failed"}'::jsonb END,metadata,tags,source,
            '00000000-0000-4000-8000-000000000001'::uuid
        FROM jsonb_to_recordset($1::jsonb) AS f(id text,span text,parent text,org text,uid text,
            minute int,elapsed int,env text,svc text,thread text,token float8,chunk float8,
            failed boolean,metadata jsonb,tags jsonb,source text)"#)
        .bind(entries)
        .execute(pool)
        .await?;
    Ok(())
}

async fn insert_metric(
    pool: &sqlx::PgPool,
    event_id: &str,
    metric_id: &str,
    trace: &str,
    span: &str,
    name: &str,
    value: f64,
    minute: i32,
) -> TestResult<()> {
    let payload = json!({"metricId":metric_id,"traceId":trace,"spanId":span,"name":name,"value":value,"timestamp":"2026-02-10T00:00:00Z","organizationId":"local","userId":"local","estimatedCost":value / 100.0,"costUnit":"USD"});
    sqlx::query("INSERT INTO public.scarlett_observability_events(kind,id,payload,\"timestamp\",project_id) VALUES ('metric',$1,$2,$3,$4)")
        .bind(event_id)
        .bind(payload)
        .bind(chrono::DateTime::parse_from_rfc3339("2026-02-10T00:00:00Z")?.with_timezone(&chrono::Utc) + chrono::Duration::minutes(i64::from(minute)))
        .bind(crate::units::observability_store::FIXTURE_PROJECT)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn aggregate_spans_filters_individual_completed_spans_and_preserves_null_distinct()
-> TestResult<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(&fx.pool, json!([
        {"id":"a","minute":0,"elapsed":100,"env":"keep","thread":"t1","token":5,"chunk":0,"failed":true,"source":"agent"},
        {"id":"a","span":"child","parent":"s","minute":1,"elapsed":25,"env":"keep","thread":"t1","token":2,"source":"tool"},
        {"id":"b","minute":1,"elapsed":300,"env":"keep","thread":"t2","token":15,"chunk":3,"source":"agent"},
        {"id":"c","minute":2,"elapsed":1,"env":"other","org":"peer","failed":true}
    ])).await?;
    let result = submit(&app, json!({
        "timeRange":window(),"groupBy":["environment"],"interval":"1m","limit":10,
        "measures":["count","errorCount","errorRate","duration.avg","timeToFirstToken.avg","timeToFirstChunk.count","countDistinct.threadId"],
        "where":{"op":"gte","left":{"path":"durationMs"},"right":{"literal":20}}
    }), StatusCode::OK).await?;
    assert_eq!(
        result,
        json!({"rows":[
        {"dimensions":{"environment":"keep"},"bucket":"2026-02-10T00:00:00.000Z","measures":{"count":1,"errorCount":1,"errorRate":1,"duration.avg":100,"timeToFirstToken.avg":5,"timeToFirstChunk.count":1,"countDistinct.threadId":1}},
        {"dimensions":{"environment":"keep"},"bucket":"2026-02-10T00:01:00.000Z","measures":{"count":2,"errorCount":0,"errorRate":0,"duration.avg":162.5,"timeToFirstToken.avg":8.5,"timeToFirstChunk.count":1,"countDistinct.threadId":2}}
    ],"truncated":false})
    );
    Ok(())
}

#[tokio::test]
async fn aggregate_spans_counts_span_usage_per_span_and_applies_cost_rules() -> TestResult<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(&fx.pool, json!([
        {"id":"usage","minute":0,"elapsed":1,"env":"priced","thread":"t"},
        {"id":"usage","span":"call","parent":"s","minute":0,"elapsed":2,"env":"priced","thread":"t"},
        {"id":"empty","minute":0,"elapsed":1,"env":"empty"}
    ])).await?;
    insert_metric(
        &fx.pool,
        "i1",
        "i1",
        "usage",
        "call",
        "scarlett_model_total_input_tokens",
        10.0,
        0,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "o1",
        "o1",
        "usage",
        "call",
        "scarlett_model_total_output_tokens",
        20.0,
        0,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "i1-duplicate",
        "i1",
        "usage",
        "call",
        "scarlett_model_total_input_tokens",
        3.0,
        0,
    )
    .await?;
    let result = submit(&app,json!({"timeRange":window(),"groupBy":["environment"],"measures":["count","tokens.input.sum","tokens.input.avg","tokens.total.avg","cost.sum","cost.avg"]}),StatusCode::OK).await?;
    assert_eq!(result["rows"][0]["measures"]["tokens.input.sum"], json!(10));
    assert_eq!(result["rows"][0]["measures"]["tokens.input.avg"], json!(10));
    assert_eq!(result["rows"][0]["measures"]["tokens.total.avg"], json!(30));
    assert!((result["rows"][0]["measures"]["cost.sum"].as_f64().unwrap() - 0.3).abs() < 1e-9);
    assert!((result["rows"][0]["measures"]["cost.avg"].as_f64().unwrap() - 0.3).abs() < 1e-9);
    assert_eq!(result["rows"][0]["cost"]["coverage"].as_f64(), Some(1.0));
    assert_eq!(result["rows"][0]["cost"]["unit"], "USD");
    assert_eq!(
        result["rows"][1]["measures"]["tokens.input.sum"],
        Value::Null
    );
    Ok(())
}

#[tokio::test]
async fn aggregate_spans_orders_groups_before_bucket_expansion_and_caps_query_contract()
-> TestResult<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"a","minute":0,"elapsed":1,"env":"first"},
            {"id":"b","minute":1,"elapsed":1,"env":"first"},
            {"id":"c","minute":2,"elapsed":1,"env":"second"},
            {"id":"d","minute":0,"elapsed":1,"env":"second"}
        ]),
    )
    .await?;
    let result = submit(&app,json!({"timeRange":window(),"interval":"1m","groupBy":["environment"],"measures":["count"],"limit":1,"orderBy":{"field":"count","direction":"desc"}}),StatusCode::OK).await?;
    assert_eq!(result["truncated"], json!(true));
    assert_eq!(result["rows"].as_array().map(Vec::len), Some(2));
    let invalid = submit(
        &app,
        json!({"timeRange":window(),"groupBy":["spanId"],"measures":["count"]}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
    assert_eq!(invalid["code"], json!("TRACE_QUERY_INVALID"));
    let related = submit(&app,json!({"timeRange":window(),"measures":["count"],"where":{"spans":{"some":{"op":"exists","path":"error"}}}}),StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(related["code"], json!("TRACE_QUERY_INVALID"));
    let too_many = submit(&app,json!({"timeRange":{"from":"2026-02-10T00:00:00Z","to":"2026-02-11T00:00:00Z"},"interval":"1m","measures":["count"]}),StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(too_many["issues"][0]["code"], json!("too_many_buckets"));
    Ok(())
}
