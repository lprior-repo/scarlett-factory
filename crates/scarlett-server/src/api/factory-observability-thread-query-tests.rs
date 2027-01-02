use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use std::{error::Error, time::Duration};
use tokio::time::timeout;
use tower::ServiceExt as _;

use super::super::observability_traces::delta_tests::{fixture, router_for};

const PATH: &str = "/api/observability/threads/query";
type TestResult<T> = Result<T, Box<dyn Error>>;

async fn submit(app: &axum::Router, body: Value, expected: StatusCode) -> TestResult<Value> {
    let req = Request::post(PATH)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    let response = timeout(Duration::from_secs(15), app.clone().oneshot(req)).await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024).await?;
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    Ok(serde_json::from_slice(&bytes)?)
}

async fn seed(
    fx: &super::super::observability_traces::delta_tests::Fixture,
    rows: Value,
) -> TestResult<()> {
    sqlx::query(r#"
        INSERT INTO public.scarlett_ai_spans
          ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
           "parentSpanId","threadId","organizationId","userId","resourceId",environment,source,
           "timeToFirstChunkMs","timeToFirstTokenMs",input,output,error,"inputPreview","outputPreview","errorPreview",project_id)
        SELECT trace_id, 'root', 'Thread fixture', 'agent_run', false, started_at::timestamp,
          ended_at::timestamp, started_at::timestamp, NULL, thread_id, organization_id, user_id,
          resource_id, environment, execution_source, chunk_ms, token_ms, input, output, error,
          input_preview, output_preview, error_preview,
          '00000000-0000-4000-8000-000000000001'::uuid
        FROM jsonb_to_recordset($1::jsonb) AS f(trace_id text, thread_id text, organization_id text,
          user_id text, resource_id text, started_at text, ended_at text, environment text,
          execution_source text, chunk_ms float8, token_ms float8, input jsonb, output jsonb,
          error jsonb, input_preview text, output_preview text, error_preview text)"#)
        .bind(rows)
        .execute(&fx.pool)
        .await?;
    Ok(())
}

fn range() -> Value {
    json!({"from":"2026-02-10T00:00:00.000Z","to":"2026-02-11T00:00:00.000Z"})
}

#[tokio::test]
async fn thread_rows_use_full_history_context_and_survive_keyset_pages() -> TestResult<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(&fx, json!([
        {"trace_id":"first","thread_id":"chat","started_at":"2026-02-10T01:00:00","ended_at":"2026-02-10T01:00:01","environment":"first","chunk_ms":0,"token_ms":4,"input":{"messages":[{"role":"user","content":"Hello from first"}]}},
        {"trace_id":"second","thread_id":"chat","started_at":"2026-02-10T02:00:00","ended_at":"2026-02-10T02:00:01","environment":"second","error":{"message":"failed"},"output":{"text":"reply"}},
        {"trace_id":"later","thread_id":"other","started_at":"2026-02-10T03:00:00","ended_at":"2026-02-10T03:00:01","organization_id":"peer","user_id":"peer"},
        {"trace_id":"legacy","thread_id":"old-local","started_at":"2026-02-10T04:00:00","ended_at":"2026-02-10T04:00:01"}
    ])).await?;

    let request = json!({
        "timeRange":{"traces":range()},
        "orderBy":[{"field":"endedAt","direction":"asc"}],
        "page":{"limit":1}
    });
    let first_page = submit(&app, request.clone(), StatusCode::OK).await?;
    assert_eq!(first_page["threads"].as_array().map(Vec::len), Some(1));
    let row = &first_page["threads"][0];
    assert_eq!(row["threadId"], "chat");
    assert_eq!(row["firstTraceId"], "first");
    assert_eq!(row["lastTraceId"], "second");
    assert_eq!(row["resourceId"], Value::Null);
    assert_eq!(row["environment"], "first");
    assert_eq!(row["status"], "error");
    assert_eq!(row["inputPreview"], "Hello from first");
    assert_eq!(row["outputPreview"], "reply");
    assert_eq!(row["errorPreview"], "failed");
    assert_eq!(row["traceCount"], 2);
    let cursor = first_page["page"]["next"]
        .as_str()
        .ok_or("missing rows cursor")?;
    let cursor_value: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(cursor)?)?;
    assert_eq!(cursor_value["result"], "threadRows");
    assert_eq!(cursor_value["values"]["threadId"], "chat");
    assert_eq!(
        cursor_value["values"]["sortValue"],
        "2026-02-10T02:00:01.000Z"
    );

    let mut filtered = request.clone();
    filtered["timeRange"] = json!({"threads":{"from":"2026-02-10T01:59:00.000Z","to":"2026-02-10T03:00:00.000Z","field":"endedAt"}});
    filtered["where"] =
        json!({"op":"eq","left":{"path":"environment"},"right":{"literal":"first"}});
    let filtered_rows = submit(&app, filtered, StatusCode::OK).await?;
    assert_eq!(filtered_rows["threads"].as_array().map(Vec::len), Some(1));
    assert_eq!(filtered_rows["threads"][0]["threadId"], "chat");
    assert_eq!(filtered_rows["threads"][0]["traceCount"], 2);

    let mut continuation = request;
    continuation["page"]["after"] = json!(cursor);
    let second_page = submit(&app, continuation, StatusCode::OK).await?;
    assert_eq!(second_page["threads"].as_array().map(Vec::len), Some(1));
    assert_eq!(second_page["threads"][0]["threadId"], "old-local");
    assert_eq!(second_page["page"]["next"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn older_thread_identity_query_keeps_scope_and_cursor_conflicts() -> TestResult<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(&fx, json!([
        {"trace_id":"a","thread_id":"alpha","started_at":"2026-02-10T01:00:00","ended_at":"2026-02-10T01:00:01","environment":"dev"},
        {"trace_id":"b","thread_id":"alpha","started_at":"2026-02-10T02:00:00","ended_at":"2026-02-10T02:00:01","environment":"prod"},
        {"trace_id":"c","thread_id":"beta","started_at":"2026-02-10T03:00:00","ended_at":"2026-02-10T03:00:01","environment":"prod"},
        {"trace_id":"foreign","thread_id":"foreign","started_at":"2026-02-10T04:00:00","ended_at":"2026-02-10T04:00:01","organization_id":"peer","user_id":"peer"}
    ])).await?;
    let body = json!({
        "traces":{"timeRange":range(),"where":{"op":"eq","left":{"path":"environment"},"right":{"literal":"prod"}}},
        "where":{"traces":{"some":{"op":"eq","left":{"path":"environment"},"right":{"literal":"prod"}}}},
        "page":{"limit":1}
    });
    let first = submit(&app, body.clone(), StatusCode::OK).await?;
    assert_eq!(first["threads"], json!([{"threadId":"alpha"}]));
    let cursor = first["page"]["next"]
        .as_str()
        .ok_or("missing identity cursor")?;
    let cursor_value: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(cursor)?)?;
    assert_eq!(cursor_value["values"]["result"], "threads");

    let mut continuation = body.clone();
    continuation["page"]["after"] = json!(cursor);
    let last = submit(&app, continuation, StatusCode::OK).await?;
    assert_eq!(last["threads"], json!([{"threadId":"beta"}]));
    assert_eq!(last["page"]["next"], Value::Null);

    let mut mismatch = body;
    mismatch["traces"]["where"]["right"]["literal"] = json!("dev");
    mismatch["page"]["after"] = json!(cursor);
    let error = submit(&app, mismatch, StatusCode::CONFLICT).await?;
    assert_eq!(error["code"], "TRACE_QUERY_CURSOR_CONFLICT");
    Ok(())
}
