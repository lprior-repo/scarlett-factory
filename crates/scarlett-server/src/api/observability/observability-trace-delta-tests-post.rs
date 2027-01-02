use super::*;
use crate::units::observability_store::FIXTURE_PROJECT;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sqlx::PgConnection;

const PINNED_PEER_BINDING: &str =
    "e72d72e84774eaba0d28fb5b03417de78107f7496478598fba8c4e714a062b58";

fn filter() -> Value {
    json!({"op":"eq","left":{"path":"environment"},"right":{"literal":"production"}})
}

fn delta_selection() -> Value {
    let mut body = selection();
    body["mode"] = json!("delta");
    body["where"] = filter();
    body
}

async fn post(router: &Router, body: &Value, status: StatusCode) -> TestResult<Value> {
    submit(router, body.to_string(), status).await
}

fn envelope(response: &Value) -> TestResult<Value> {
    let raw = response["deltaCursor"]
        .as_str()
        .ok_or("missing deltaCursor")?;
    Ok(serde_json::from_slice(&URL_SAFE_NO_PAD.decode(raw)?)?)
}

async fn write_root(
    db: &mut PgConnection,
    trace: &str,
    span: &str,
    environment: &str,
    owner: (&str, &str),
    started: &str,
    complete: bool,
) -> TestResult<String> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans ("traceId", "spanId", name, "spanType",
        "isEvent", "startedAt", "endedAt", "createdAt", "organizationId", "userId", environment, output, project_id)
        VALUES ($1,$2,'Delta root','agent_run',false,$3::text::timestamp,
            CASE WHEN $4 THEN $3::text::timestamp END,$3::text::timestamp,$5,$6,$7,'{"text":" reply "}'::jsonb,$8)"#,
    )
    .bind(trace)
    .bind(span)
    .bind(started)
    .bind(complete)
    .bind(owner.0)
    .bind(owner.1)
    .bind(environment)
    .bind(FIXTURE_PROJECT)
    .execute(&mut *db)
    .await?;
    Ok(sqlx::query_scalar(
        r#"SELECT xact_id::text || ':' || cursor_id::text
        FROM scarlett_span_changes WHERE trace_id=$1 AND span_id=$2 ORDER BY cursor_id DESC LIMIT 1"#,
    )
    .bind(trace)
    .bind(span)
    .fetch_one(db)
    .await?)
}

async fn horizon(pool: &PgPool) -> TestResult<String> {
    Ok(
        sqlx::query_scalar("SELECT pg_snapshot_xmin(pg_current_snapshot())::text")
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn post_trace_delta_pages_real_outbox_and_applies_authorized_filters() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let local = ("local", "local");
    let started = "2026-02-10T11:13:14.123456";
    let mut writer = fx.pool.begin().await?;
    let first_marker = write_root(
        &mut writer,
        "first",
        "winner",
        "production",
        local,
        started,
        true,
    )
    .await?;
    let open_xact = first_marker
        .split_once(':')
        .ok_or("missing transaction id")?
        .0;
    let mut body = delta_selection();
    body["limit"] = json!(" 1 ");
    let bootstrap = post(&router, &body, StatusCode::OK).await?;
    let cursor = envelope(&bootstrap)?;
    assert_eq!(bootstrap["traces"], json!([]));
    assert_eq!(bootstrap["delta"], json!({"limit":1,"hasMore":false}));
    assert_eq!(cursor["version"], 1);
    assert_eq!(cursor["kind"], "trace-delta");
    assert_eq!(cursor["adapter"], "pg");
    assert_eq!(cursor["watermark"], format!("{open_xact}:0"));
    assert!(cursor["binding"].as_str().is_some_and(|binding| binding.len() == 64));
    body["after"] = bootstrap["deltaCursor"].clone();
    assert_eq!(post(&router, &body, StatusCode::OK).await?, bootstrap);

    for (trace, span, env, owner, time, complete) in [
        ("wrong-env", "root", "development", local, started, true),
        (
            "peer-org",
            "root",
            "production",
            ("peer", "local"),
            started,
            true,
        ),
        (
            "peer-user",
            "root",
            "production",
            ("local", "peer"),
            started,
            true,
        ),
        (
            "out-of-range",
            "root",
            "production",
            local,
            "2026-02-11T00:00:00",
            true,
        ),
        ("running", "root", "production", local, started, false),
        ("superseded", "older", "production", local, started, true),
        (
            "superseded",
            "winner",
            "production",
            ("local", "peer"),
            started,
            true,
        ),
    ] {
        write_root(&mut writer, trace, span, env, owner, time, complete).await?;
    }
    let mut later_writer = fx.pool.begin().await?;
    let next_marker = write_root(
        &mut later_writer,
        "second",
        "root",
        "production",
        local,
        "2026-02-10T03:04:05",
        true,
    )
    .await?;
    later_writer.commit().await?;
    assert_eq!(post(&router, &body, StatusCode::OK).await?, bootstrap);
    writer.commit().await?;

    let first = post(&router, &body, StatusCode::OK).await?;
    assert_eq!(trace_ids(&first), [Some("first")]);
    assert_eq!(first["delta"], json!({"limit":1,"hasMore":true}));
    assert_eq!(envelope(&first)?["watermark"], first_marker);
    assert_eq!(first["traces"][0]["rootSpanId"], "winner");
    assert_eq!(first["traces"][0]["startedAt"], "2026-02-10T11:13:14.123Z");
    assert_eq!(first["traces"][0]["outputPreview"], "reply");
    assert!(first["traces"][0].get("output").is_none());
    assert!(first.get("page").is_none() && first.get("pagination").is_none());

    body["after"] = first["deltaCursor"].clone();
    body.as_object_mut()
        .ok_or("invalid fixture")?
        .remove("rootSource");
    body["timeRange"]["from"] = json!("2026-02-10T01:00:00+01:00");
    let fresh_router = router_for(&fx).await?;
    let second = post(&fresh_router, &body, StatusCode::OK).await?;
    assert_eq!(trace_ids(&second), [Some("second")]);
    assert_eq!(second["delta"], json!({"limit":1,"hasMore":false}));
    assert_eq!(envelope(&second)?["watermark"], next_marker);
    body["after"] = second["deltaCursor"].clone();
    let empty = post(&fresh_router, &body, StatusCode::OK).await?;
    assert_eq!(empty["traces"], json!([]));
    assert_eq!(
        envelope(&empty)?["watermark"],
        format!("{}:0", horizon(&fx.pool).await?),
    );
    Ok(())
}

#[tokio::test]
async fn post_trace_delta_reuses_offset_baseline_and_rejects_incompatible_cursors() -> TestResult<()>
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (_, caps) = get_json(&router, "/api/observability/capabilities").await?;
    assert_eq!(caps["capabilities"]["deltaPolling"], true);
    let mut page = selection();
    page["where"] = filter();
    page["pagination"] = json!({"page":0,"perPage":1});
    let offset = post(&router, &page, StatusCode::OK).await?;
    assert_eq!(offset["traces"], json!([]));
    assert_eq!(offset["pagination"]["total"], 0);
    let base = envelope(&offset)?;
    assert!(base["binding"].as_str().is_some_and(|binding| binding.len() == 64));
    assert_eq!(base["watermark"], format!("{}:0", horizon(&fx.pool).await?));
    let mut body = delta_selection();
    body["after"] = offset["deltaCursor"].clone();
    let empty = post(&router, &body, StatusCode::OK).await?;
    assert_eq!(empty["traces"], json!([]));
    assert_eq!(empty["delta"], json!({"limit":10,"hasMore":false}));
    assert_eq!(envelope(&empty)?["binding"], base["binding"]);

    let mut changed = body.clone();
    changed["where"]["right"]["literal"] = json!("development");
    let conflict = "TRACE_QUERY_CURSOR_CONFLICT";
    let malformed = "TRACE_QUERY_CURSOR_MALFORMED";
    assert_eq!(
        post(&router, &changed, StatusCode::CONFLICT).await?["code"],
        conflict,
    );
    changed = body.clone();
    changed["timeRange"]["to"] = json!("2026-02-12T00:00:00Z");
    assert_eq!(
        post(&router, &changed, StatusCode::CONFLICT).await?["code"],
        conflict,
    );
    for (changes, status, code) in [
        (
            json!({"adapter":"clickhouse","watermark":"bad"}),
            StatusCode::CONFLICT,
            conflict,
        ),
        (
            json!({"binding":PINNED_PEER_BINDING}),
            StatusCode::CONFLICT,
            conflict,
        ),
        (
            json!({"watermark":"9223372036854775808:1"}),
            StatusCode::BAD_REQUEST,
            malformed,
        ),
        (json!({"extra":true}), StatusCode::BAD_REQUEST, malformed),
    ] {
        let mut forged = base.clone();
        forged
            .as_object_mut()
            .ok_or("invalid envelope")?
            .extend(changes.as_object().ok_or("invalid test")?.clone());
        body["after"] = json!(URL_SAFE_NO_PAD.encode(forged.to_string()));
        assert_eq!(post(&router, &body, status).await?["code"], code);
    }
    let mut ahead = base;
    ahead["watermark"] = json!("09223372036854775807:0001");
    body["after"] = json!(URL_SAFE_NO_PAD.encode(ahead.to_string()));
    let empty = post(&router, &body, StatusCode::OK).await?;
    assert_eq!(empty["traces"], json!([]));
    assert_eq!(envelope(&empty)?, ahead);
    Ok(())
}

#[tokio::test]
async fn post_trace_delta_checks_readiness_and_rejects_body_scope() -> TestResult<()> {
    let fx = fixture().await?;
    let disabled = super::router_without_local_store(&fx);
    let (_, caps) = get_json(&disabled, "/api/observability/capabilities").await?;
    assert_eq!(caps["capabilities"]["deltaPolling"], false);
    assert_eq!(caps["capabilities"]["traceAggregate"], false);
    assert_eq!(caps["capabilities"]["aggregateTimeToFirstMeasures"], false);
    let mut body = delta_selection();
    assert_eq!(
        post(&disabled, &body, StatusCode::NOT_IMPLEMENTED).await?,
        json!({
            "code":"TRACE_QUERY_UNSUPPORTED", "message":"This storage provider does not support observability delta polling"
        }),
    );
    body["after"] = json!("bad-cursor");
    assert_eq!(
        post(&disabled, &body, StatusCode::BAD_REQUEST).await?["code"],
        "TRACE_QUERY_CURSOR_MALFORMED",
    );

    let router = router_for(&fx).await?;
    let mut body = delta_selection();
    let foreign = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(QUERY)
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::ORIGIN, "https://peer.example")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    let response = timeout(REQUEST_LIMIT, router.clone().oneshot(foreign)).await??;
    response_json(response, StatusCode::UNAUTHORIZED).await?;
    for (field, value, message) in [
        (
            "rootSource",
            json!("aggregated"),
            "Aggregated roots do not support delta mode",
        ),
        ("mode", json!("page"), "Invalid input: expected \"delta\""),
        (
            "after",
            json!(""),
            "Too small: expected string to have >=1 characters",
        ),
        (
            "limit",
            json!(1.5),
            "Invalid input: expected int, received number",
        ),
        ("limit", json!(101), "Too big: expected number to be <=100"),
    ] {
        let mut invalid = delta_selection();
        invalid[field] = value;
        let response = post(&router, &invalid, StatusCode::UNPROCESSABLE_ENTITY).await?;
        assert_eq!(
            response["issues"],
            json!([{"code":"invalid_request","path":[field],"message":message}]),
        );
    }
    body["userId"] = json!("peer");
    body["organizationId"] = json!("peer");
    body["page"] = json!({});
    let invalid = post(&router, &body, StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(
        invalid["issues"],
        json!([
            {"code":"invalid_request","path":[],"message":"Unrecognized keys: \"userId\", \"organizationId\""},
            {"code":"invalid_request","path":["page"],"message":"Delta trace queries do not support page"}
        ])
    );
    Ok(())
}
