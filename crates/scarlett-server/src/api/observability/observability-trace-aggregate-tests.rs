use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::error::Error;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt as _;

use super::super::observability_traces::delta_tests::{fixture, router_for};
use crate::units::observability_store::FIXTURE_PROJECT;

const PATH: &str = "/api/observability/traces/aggregate";
static REQUESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

#[path = "observability-trace-aggregate/usage-tests.rs"]
mod usage;

async fn submit(app: &axum::Router, body: Value, status: StatusCode) -> Result<Value> {
    let req = Request::post(PATH)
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
    let reply = timeout(Duration::from_secs(15), app.clone().oneshot(req)).await??;
    let actual = reply.status();
    let bytes = to_bytes(reply.into_body(), super::sql::BYTE_CAP).await?;
    assert_eq!(actual, status, "{}", String::from_utf8_lossy(&bytes));
    Ok(serde_json::from_slice(&bytes)?)
}

fn window() -> Value {
    json!({"from":"2026-02-10T01:00:00+01:00","to":"2026-02-10T01:03:00+01:00"})
}

async fn seed(pool: &PgPool, entries: Value) -> Result<()> {
    sqlx::query(r#"
       INSERT INTO public.scarlett_ai_spans
          ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
           "parentSpanId", environment,"serviceName","threadId","organizationId","errorCount",
           "timeToFirstTokenMs","timeToFirstChunkMs","error",metadata,tags,project_id)
       SELECT id, COALESCE(span, 'r'), 'Aggregate fixture', 'agent_run', false,
          timestamp '2026-02-10 00:00:10' + minute * interval '1 minute',
          timestamp '2026-02-10 00:00:10' + minute * interval '1 minute' + elapsed * interval '1 millisecond',
          timestamp '2026-02-10 00:00:10', parent, env, svc, thread, org, 99, token, chunk,
          CASE WHEN failed THEN '{"message":"failed"}'::jsonb END, metadata, tags, $2
       FROM jsonb_to_recordset($1::jsonb) AS f(id text, span text, parent text, org text,
            minute int, elapsed int, env text, svc text, thread text, token float8, chunk float8,
            failed boolean, metadata jsonb, tags jsonb)"#)
        .bind(entries).bind(FIXTURE_PROJECT).execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn having_filters_whole_groups_before_bucket_expansion() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(&fx.pool, json!([
        {"id":"a","env":"keep","minute":0,"elapsed":100,"chunk":0,"failed":true},
        {"id":"b","env":"keep","minute":2,"elapsed":300,"failed":true},
        {"id":"c","env":"reject","minute":0,"elapsed":1},
        {"id":"d","env":"reject","minute":0,"elapsed":1},
        {"id":"e","env":"reject","minute":0,"elapsed":1},
        {"id":"e","span":"child","parent":"r","env":"keep","minute":1,"elapsed":1,"failed":true},
        {"id":"f","env":"keep","minute":1,"elapsed":1,"failed":true},
        {"id":"g","env":"keep","minute":1,"elapsed":1,"failed":true},
        {"id":"h","env":"keep","minute":1,"elapsed":1,"failed":true}
    ])).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"f","span":"new","env":"keep","minute":1,"failed":true},
            {"id":"g","span":"new","env":"keep","minute":3,"elapsed":1,"failed":true},
            {"id":"h","span":"new","env":"keep","minute":1,"elapsed":1,"org":"peer","failed":true}
        ]),
    )
    .await?;
    let request = json!({"timeRange":window(),"interval":"1m","limit":1,"groupBy":["environment"],
        "measures":["errorCount","errorRate","duration.avg","timeToFirstChunk.count","timeToFirstChunk.avg"],
        "having":{"op":"gte","left":{"path":"errorCount"},"right":{"literal":2}}});
    assert_eq!(
        submit(&app, request, StatusCode::OK).await?,
        json!({"rows":[
        {"dimensions":{"environment":"keep"},"bucket":"2026-02-10T00:00:00.000Z","measures":{
            "errorCount":1,"errorRate":1,"duration.avg":100,"timeToFirstChunk.count":1,"timeToFirstChunk.avg":0}},
        {"dimensions":{"environment":"keep"},"bucket":"2026-02-10T00:01:00.000Z","measures":{
            "errorCount":1,"errorRate":1,"duration.avg":1,"timeToFirstChunk.count":0,"timeToFirstChunk.avg":null}},
        {"dimensions":{"environment":"keep"},"bucket":"2026-02-10T00:02:00.000Z","measures":{
            "errorCount":1,"errorRate":1,"duration.avg":300,"timeToFirstChunk.count":0,"timeToFirstChunk.avg":null}}
    ],"truncated":false})
    );
    Ok(())
}

#[tokio::test]
async fn ranks_groups_once_and_keeps_null_distinct_from_empty() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"a","env":"","svc":"svc","minute":1,"elapsed":1},
            {"id":"b","env":"","svc":"svc","minute":2,"elapsed":1,"token":10,"thread":"t"},
            {"id":"c","env":"","svc":"svc","minute":2,"elapsed":1,"token":30,"thread":"t"},
            {"id":"d","svc":"svc","minute":0,"elapsed":1,"token":20,"thread":"t"},
            {"id":"e","svc":"svc","minute":0,"elapsed":1},
            {"id":"f","env":"","svc":"zz","minute":1,"elapsed":1},
            {"id":"g","env":"","svc":"zz","minute":1,"elapsed":1},
            {"id":"h","env":"","svc":"zz","minute":1,"elapsed":1}
        ]),
    )
    .await?;
    let request = json!({"timeRange":window(),"interval":"1m","limit":2,"groupBy":["environment","serviceName"],
        "measures":["timeToFirstToken.avg","timeToFirstToken.count","timeToFirstToken.p50","countDistinct.${threadId}"],
        "orderBy":{"field":"timeToFirstToken.avg","direction":"desc"},
        "having":{"op":"in","value":{"path":"count"},"set":[2,3]}});
    assert_eq!(
        submit(&app, request, StatusCode::OK).await?,
        json!({"rows":[
        {"dimensions":{"environment":"","serviceName":"svc"},"bucket":"2026-02-10T00:01:00.000Z","measures":{
            "timeToFirstToken.avg":null,"timeToFirstToken.count":0,"timeToFirstToken.p50":null,"countDistinct.threadId":0}},
        {"dimensions":{"environment":"","serviceName":"svc"},"bucket":"2026-02-10T00:02:00.000Z","measures":{
            "timeToFirstToken.avg":20,"timeToFirstToken.count":2,"timeToFirstToken.p50":20,"countDistinct.threadId":1}},
        {"dimensions":{"environment":null,"serviceName":"svc"},"bucket":"2026-02-10T00:00:00.000Z","measures":{
            "timeToFirstToken.avg":20,"timeToFirstToken.count":1,"timeToFirstToken.p50":20,"countDistinct.threadId":1}}
    ],"truncated":true})
    );
    Ok(())
}

#[tokio::test]
async fn ungrouped_uses_bound_root_predicates_and_has_no_synthetic_empty_row() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(&fx.pool, json!([
        {"id":"a","minute":0,"elapsed":125,"metadata":{"team' ":"\u{2003}alpha "},"tags":[" alpha ","alpha",123]},
        {"id":"b","minute":0,"elapsed":124,"metadata":{"team' ":"alpha"},"tags":["alpha"]},
        {"id":"c","minute":0,"elapsed":125,"org":"peer","metadata":{"team' ":"alpha"},"tags":["alpha"]},
        {"id":"d","minute":0,"elapsed":125,"metadata":{"team' ":"alpha"},"tags":{"alpha":true}}
    ])).await?;
    let mut body = json!({"timeRange":window(),"measures":["count","countDistinct.${metadata.team' }"],
    "where":{"op":"and","args":[
        {"op":"gte","left":{"path":"durationMs"},"right":{"literal":125}},
        {"op":"includes","path":"tags","value":"alpha"},
        {"op":"eq","left":{"path":"${metadata.team' }"},"right":{"literal":"alpha"}}
    ]}});
    assert_eq!(
        submit(&app, body.clone(), StatusCode::OK).await?,
        json!({"rows":[
        {"measures":{"count":1,"countDistinct.metadata.team' ":1}}
    ],"truncated":false})
    );
    body["where"]["args"][0]["right"]["literal"] = 126.into();
    assert_eq!(
        submit(&app, body, StatusCode::OK).await?,
        json!({"rows":[],"truncated":false})
    );
    Ok(())
}

#[tokio::test]
async fn not_includes_matches_absent_or_nonmatching_tags() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"empty","env":"empty","minute":0,"elapsed":1,"tags":[]},
            {"id":"malformed","env":"malformed","minute":0,"elapsed":1,"tags":{"alpha":true}},
            {"id":"missing","env":"missing","minute":0,"elapsed":1},
            {"id":"nonstring","env":"nonstring","minute":0,"elapsed":1,"tags":[123,null,"   "]},
            {"id":"other","env":"other","minute":0,"elapsed":1,"tags":["beta"]},
            {"id":"match","env":"match","minute":0,"elapsed":1,"tags":["alpha"]}
        ]),
    )
    .await?;
    let request = json!({"timeRange":window(),"groupBy":["environment"],"measures":["count"],
        "where":{"op":"notIncludes","path":"tags","value":"alpha"}});
    assert_eq!(
        submit(&app, request, StatusCode::OK).await?,
        json!({"rows":[
            {"dimensions":{"environment":"empty"},"measures":{"count":1}},
            {"dimensions":{"environment":"malformed"},"measures":{"count":1}},
            {"dimensions":{"environment":"missing"},"measures":{"count":1}},
            {"dimensions":{"environment":"nonstring"},"measures":{"count":1}},
            {"dimensions":{"environment":"other"},"measures":{"count":1}}
        ],"truncated":false})
    );
    Ok(())
}

async fn large_labels(pool: &PgPool, label_size: i32) -> Result<()> {
    sqlx::query(
        r#"UPDATE public.scarlett_ai_spans
           SET environment = CASE WHEN "traceId" = 'last' THEN repeat('z', $1 + 1)
                                  ELSE repeat('a', $2) END"#,
    )
    .bind(super::sql::BYTE_CAP as i32)
    .bind(label_size)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn caps_emitted_buckets_without_charging_lookahead() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"a","minute":0,"elapsed":1},
            {"id":"b","minute":1,"elapsed":1},
            {"id":"last","minute":0,"elapsed":1}
        ]),
    )
    .await?;
    let label_size = (super::sql::BYTE_CAP / 2 - 512) as i32;
    large_labels(&fx.pool, label_size).await?;
    let plan = json!({"timeRange":window(),"interval":"1m","limit":1,
        "groupBy":["environment"],"measures":["count"]});
    let body = submit(&app, plan.clone(), StatusCode::OK).await?;
    let rows = body["rows"].as_array().ok_or("missing aggregate rows")?;
    assert_eq!(rows.len(), 2);
    assert_eq!(body["truncated"], true);
    for (row, bucket) in rows
        .iter()
        .zip(["2026-02-10T00:00:00.000Z", "2026-02-10T00:01:00.000Z"])
    {
        let label = row["dimensions"]["environment"]
            .as_str()
            .ok_or("missing label")?;
        assert_eq!(label.len(), label_size as usize);
        assert!(label.bytes().all(|byte| byte == b'a'));
        assert_eq!(row["bucket"], bucket);
        assert_eq!(row["measures"], json!({"count":1}));
    }
    for size in [super::sql::BYTE_CAP / 2, super::sql::BYTE_CAP / 2 + 1] {
        large_labels(&fx.pool, size as i32).await?;
        assert_eq!(
            submit(&app, plan.clone(), StatusCode::SERVICE_UNAVAILABLE).await?,
            json!({
                "code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limit"
            })
        );
    }
    Ok(())
}

#[tokio::test]
async fn validates_before_storage_and_rejects_outside_slice() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    let rejected = submit(&app, json!({}), StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(rejected["message"], "The trace aggregate query is invalid");
    assert_eq!(rejected["issues"][0]["path"], json!(["timeRange"]));
    assert_eq!(rejected["issues"][1]["path"], json!(["measures"]));
    for body in [
        json!({"timeRange":window(),"measures":["tokens.input.sum"],"where":{"scores":{"some":{"op":"exists","path":"spanId"}}}}),
        json!({"timeRange":window(),"measures":["count"],"where":{"feedback":{"some":{"op":"eq","left":{"path":"feedbackType"},"right":{"literal":"thumbs-up"}}}}}),
        json!({"timeRange":window(),"measures":["count"],"where":{"spans":{"some":{"op":"gt","left":{"path":"durationMs"},"right":{"literal":10}}}}}),
        json!({"timeRange":window(),"measures":["count"],"where":{"spans":{"some":{"op":"matches","left":{"path":"name"},"right":{"literal":"tool"}}}}}),
    ] {
        let rejected = submit(&app, body, StatusCode::NOT_IMPLEMENTED).await?;
        assert_eq!(rejected["code"], "TRACE_AGGREGATE_UNSUPPORTED");
    }
    let eligible = submit(
        &app,
        json!({"timeRange":window(),"measures":["count"],"where":{"spans":{"some":{"op":"exists","path":"error"}}}}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(eligible["rows"], json!([]));
    assert_eq!(eligible["truncated"], false);
    let rejected = submit(&app, json!({"timeRange":window(),"measures":["countDistinct.threadId","countDistinct.${threadId}"]}), StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(rejected["issues"][0]["path"], json!(["measures", 1]));
    Ok(())
}

#[tokio::test]
async fn related_span_selectors_filter_roots_without_child_fanout() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(&fx.pool, json!([
        {"id":"t-err","minute":0,"elapsed":100,"env":"hit","failed":true},
        {"id":"t-err","span":"c1","parent":"r","minute":0,"elapsed":10,"failed":true},
        {"id":"t-err","span":"c2","parent":"r","minute":0,"elapsed":10,"failed":false},
        {"id":"t-clean","minute":1,"elapsed":50,"env":"hit","failed":false},
        {"id":"t-clean","span":"c1","parent":"r","minute":1,"elapsed":5,"failed":false},
        {"id":"t-peer","minute":2,"elapsed":50,"env":"hit","failed":false},
        {"id":"t-peer","span":"c1","parent":"r","minute":2,"elapsed":5,"org":"peer","failed":true},
        {"id":"t-model","minute":0,"elapsed":50,"env":"model","failed":false},
        {"id":"t-model","span":"c1","parent":"r","minute":0,"elapsed":5,"failed":false}
    ])).await?;
    let status_eq = json!({"op":"eq","left":{"path":"status"},"right":{"literal":"error"}});
    let cases: [(Value, Value); 6] = [
        (
            json!({"spans":{"some":status_eq.clone()}}),
            json!([{"dimensions":{"environment":"hit"},"measures":{"count":1}}]),
        ),
        (
            json!({"spans":{"some":{"op":"ne","left":{"path":"status"},"right":{"literal":"error"}}}}),
            json!([
                {"dimensions":{"environment":"hit"},"measures":{"count":3}},
                {"dimensions":{"environment":"model"},"measures":{"count":1}}
            ]),
        ),
        (
            json!({"op":"and","args":[
                {"op":"eq","left":{"path":"environment"},"right":{"literal":"hit"}},
                {"op":"not","arg":{"spans":{"none":status_eq.clone()}}}
            ]}),
            json!([{"dimensions":{"environment":"hit"},"measures":{"count":1}}]),
        ),
        (
            json!({"spans":{"none":status_eq.clone()}}),
            json!([
                {"dimensions":{"environment":"hit"},"measures":{"count":2}},
                {"dimensions":{"environment":"model"},"measures":{"count":1}}
            ]),
        ),
        (
            json!({"spans":{"some":{"op":"eq","left":{"path":"model"},"right":{"literal":"gpt-4"}}}}),
            json!([]),
        ),
        (
            json!({"spans":{"some":{"op":"in","value":{"path":"spanType"},"set":["agent_run"]}}}),
            json!([
                {"dimensions":{"environment":"hit"},"measures":{"count":3}},
                {"dimensions":{"environment":"model"},"measures":{"count":1}}
            ]),
        ),
    ];
    for (cond, rows) in cases {
        let body = json!({"timeRange":window(),"groupBy":["environment"],"measures":["count"],"where":cond});
        assert_eq!(
            submit(&app, body, StatusCode::OK).await?,
            json!({"rows":rows,"truncated":false})
        );
    }
    Ok(())
}

#[tokio::test]
async fn related_span_where_respects_resource_budget() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"ta","minute":0,"elapsed":10,"env":"x","failed":true},
            {"id":"tb","minute":1,"elapsed":10,"env":"y","failed":true}
        ]),
    )
    .await?;
    let plan = json!({"timeRange":window(),"groupBy":["environment"],"measures":["count"],
        "where":{"spans":{"some":{"op":"eq","left":{"path":"status"},"right":{"literal":"error"}}}}});
    async fn relabel(pool: &PgPool, trace: &str, letter: &str, size: i32) -> Result<()> {
        sqlx::query(r#"UPDATE public.scarlett_ai_spans SET environment = repeat($2, $1) WHERE "traceId" = $3"#)
            .bind(size)
            .bind(letter)
            .bind(trace)
            .execute(pool)
            .await?;
        Ok(())
    }
    let under = (super::sql::BYTE_CAP / 2 - 512) as i32;
    relabel(&fx.pool, "ta", "a", under).await?;
    relabel(&fx.pool, "tb", "b", under).await?;
    let ok = submit(&app, plan.clone(), StatusCode::OK).await?;
    assert_eq!(ok["rows"].as_array().map(|rows| rows.len()), Some(2));
    for size in [super::sql::BYTE_CAP / 2, super::sql::BYTE_CAP / 2 + 1] {
        relabel(&fx.pool, "ta", "a", size as i32).await?;
        relabel(&fx.pool, "tb", "b", size as i32).await?;
        assert_eq!(
            submit(&app, plan.clone(), StatusCode::SERVICE_UNAVAILABLE).await?,
            json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limit"})
        );
    }
    Ok(())
}
