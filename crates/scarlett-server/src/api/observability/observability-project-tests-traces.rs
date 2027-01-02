use super::*;

const DAY_END: &str = "2026-01-02T00:00:00.000Z";
const INPUT_METRIC: &str = "scarlett_model_total_input_tokens";

async fn insert_root(
    lab: &Lab,
    project: Uuid,
    trace: &str,
    span: &str,
    thread: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
           ("traceId","spanId","parentSpanId",name,"spanType","isEvent",
            "startedAt","endedAt","createdAt","startedAtZ","endedAtZ","createdAtZ",
            "threadId","organizationId","userId",project_id)
           VALUES ($1,$2,NULL,$3,'agent_run',false,
            $4::text::timestamp,$5::text::timestamp,$4::text::timestamp,
            $4::text::timestamptz,$5::text::timestamptz,$4::text::timestamptz,
            $6,'local','local',$7)"#,
    )
    .bind(trace)
    .bind(span)
    .bind(format!("root-{span}"))
    .bind(HOUR_0)
    .bind(HOUR_1)
    .bind(thread)
    .bind(project)
    .execute(lab.pool())
    .await?;
    Ok(())
}

#[tokio::test]
async fn trace_list_filters_by_run_within_project() -> TestResult {
    let lab = Lab::start().await?;
    insert_root(&lab, PROJECT_A, "trace-run-a", "root-run-a", "thread-a").await?;
    insert_root(&lab, PROJECT_A, "trace-run-b", "root-run-b", "thread-b").await?;
    insert_root(&lab, PROJECT_B, "trace-foreign", "root-foreign", "thread-c").await?;
    sqlx::query(r#"UPDATE scarlett_ai_spans SET "runId" = CASE WHEN "traceId" = 'trace-run-b' THEN 'run-b' ELSE 'run-a' END WHERE "traceId" IN ('trace-run-a','trace-run-b','trace-foreign')"#).execute(lab.pool()).await?;
    let selected = lab.get(PROJECT_A, "/api/observability/traces?runId=run-a").await?;
    assert_eq!(ids(&selected, "spans", "traceId")?, ["trace-run-a"]);
    let other = lab.get(PROJECT_A, "/api/observability/traces?runId=run-b").await?;
    assert_eq!(ids(&other, "spans", "traceId")?, ["trace-run-b"]);
    Ok(())
}

async fn insert_usage(
    lab: &Lab,
    project: Uuid,
    id: &str,
    trace: &str,
    metric: &str,
    value: i64,
) -> TestResult {
    insert_signal(
        lab.pool(),
        Some(project),
        "metric",
        id,
        HOUR_0,
        json!({"metricId":metric,"traceId":trace,"spanId":null,"name":INPUT_METRIC,
               "value":value,"organizationId":"local","userId":"local"}),
    )
    .await
}

fn range() -> Value {
    json!({"from":HOUR_0,"to":DAY_END})
}

fn ids<'a>(body: &'a Value, collection: &str, field: &str) -> TestResult<Vec<&'a str>> {
    let rows = body[collection]
        .as_array()
        .ok_or_else(|| format!("{collection} must be an array: {body}"))?;
    let mut found = Vec::with_capacity(rows.len());
    for row in rows {
        found.push(
            row[field]
                .as_str()
                .ok_or_else(|| format!("{field} missing in {row}"))?,
        );
    }
    Ok(found)
}

async fn assert_same_missing(
    lab: &Lab,
    foreign_path: &str,
    missing_path: &str,
    foreign_id: &str,
    missing_id: &str,
) -> TestResult {
    let foreign = lab.send(Method::GET, PROJECT_B, foreign_path, None).await?;
    let missing = lab.send(Method::GET, PROJECT_B, missing_path, None).await?;
    assert_eq!(foreign.0, StatusCode::NOT_FOUND, "{}", foreign.1);
    assert_eq!(foreign.0, missing.0, "{foreign_path} vs {missing_path}");
    let normalized = foreign.1.to_string().replace(foreign_id, missing_id);
    let normalized: Value = serde_json::from_str(&normalized)?;
    assert_eq!(
        normalized, missing.1,
        "foreign id must look like a missing id"
    );
    Ok(())
}

#[tokio::test]
async fn aggregated_roots_select_scoped_spans_across_pagination_modes() -> TestResult {
    let lab = Lab::start().await?;
    for (project, span, thread) in [(PROJECT_A, "a", "first"), (PROJECT_B, "b", "second")] {
        insert_root(&lab, project, "shared", span, thread).await?;
    }
    insert_root(&lab, PROJECT_A, "shared", "child", "child-thread").await?;
    insert_root(&lab, PROJECT_A, "external", "remote", "remote-thread").await?;
    sqlx::query(r#"UPDATE scarlett_ai_spans SET "parentSpanId" = 'a', error = '{}'::jsonb
                  WHERE "spanId" IN ('child', 'b')"#).execute(lab.pool()).await?;
    sqlx::query(r#"UPDATE scarlett_ai_spans SET "parentSpanId" = 'outside', "errorCount" = 4
                  WHERE "spanId" = 'remote'"#).execute(lab.pool()).await?;
    let path = "/api/observability/traces/query";
    let mut query = json!({"rootSource":"aggregated","timeRange":range(),"page":{"limit":1}});
    let first = lab.post(PROJECT_A, path, query.clone()).await?;
    assert_eq!(ids(&first, "traces", "rootSpanId")?, ["remote"]);
    assert_eq!(first["traces"][0]["rootKind"], "external");
    assert_eq!(first["traces"][0]["errorCount"], 4);
    query["page"]["after"] = first["page"]["next"].clone();
    assert!(query["page"]["after"].is_string());
    let second = lab.post(PROJECT_A, path, query.clone()).await?;
    assert_eq!(ids(&second, "traces", "rootSpanId")?, ["a"]);
    assert_eq!(second["traces"][0]["rootKind"], "native");
    assert_eq!(second["traces"][0]["runtimeDurationMs"].as_f64(), Some(3_600_000.0));
    assert_eq!(second["traces"][0]["errorCount"], 1);
    query["rootSource"] = json!("legacy");
    assert_eq!(lab.send(Method::POST, PROJECT_A, path, Some(query)).await?.0, StatusCode::CONFLICT);
    let offset = json!({"rootSource":"aggregated","timeRange":range(),"pagination":{"page":0,"perPage":10}});
    let foreign = lab.post(PROJECT_B, path, offset.clone()).await?;
    assert_eq!(ids(&foreign, "traces", "rootSpanId")?, ["b"]);
    assert_eq!(foreign["traces"][0]["rootKind"], "external");
    assert_eq!(foreign["pagination"]["total"], 1);
    let own = lab.post(PROJECT_A, path, offset).await?;
    assert_eq!(own["pagination"]["total"], 2);
    let groups = lab.post(PROJECT_A, path, json!({"rootSource":"aggregated","timeRange":range(),"group":{"by":["threadId"]}})).await?;
    assert_eq!(ids(&groups, "groups", "threadId")?, ["first", "remote-thread"]);
    Ok(())
}

#[tokio::test]
async fn trace_list_detail_and_related_routes_hide_other_projects() -> TestResult {
    let lab = Lab::start().await?;
    insert_root(&lab, PROJECT_A, "trace-a", "root-a", "thread-a").await?;
    insert_root(&lab, PROJECT_B, "trace-b", "root-b", "thread-b").await?;

    let a = lab.get(PROJECT_A, "/api/observability/traces").await?;
    assert_eq!(ids(&a, "spans", "traceId")?, ["trace-a"]);
    let b = lab.get(PROJECT_B, "/api/observability/traces").await?;
    assert_eq!(ids(&b, "spans", "traceId")?, ["trace-b"]);

    let named = lab
        .get(PROJECT_A, "/api/observability/traces?name=root-root-a")
        .await?;
    assert_eq!(named["pagination"]["total"], 1);
    let other_name = lab
        .get(PROJECT_A, "/api/observability/traces?name=root-root-b")
        .await?;
    assert_eq!(other_name["pagination"]["total"], 0);
    let window = json!({"start":DAY_END,"end":"2026-01-03T00:00:00.000Z"});
    let encoded: String = form_urlencoded::byte_serialize(window.to_string().as_bytes()).collect();
    let outside = lab
        .get(
            PROJECT_A,
            &format!("/api/observability/traces?dateRange={encoded}"),
        )
        .await?;
    assert_eq!(outside["pagination"]["total"], 0);

    let detail = lab
        .get(PROJECT_A, "/api/observability/traces/trace-a")
        .await?;
    assert_eq!(detail["traceId"], "trace-a");
    assert_eq!(ids(&detail, "spans", "spanId")?, ["root-a"]);

    for (foreign, missing) in [
        (
            "/api/observability/traces/trace-a",
            "/api/observability/traces/missing",
        ),
        (
            "/api/observability/traces/trace-a/spans/root-a",
            "/api/observability/traces/missing/spans/root-a",
        ),
        (
            "/api/observability/traces/trace-a/branches/root-a",
            "/api/observability/traces/missing/branches/root-a",
        ),
        (
            "/api/observability/traces/trace-a/trajectory",
            "/api/observability/traces/missing/trajectory",
        ),
    ] {
        assert_same_missing(&lab, foreign, missing, "trace-a", "missing").await?;
    }
    Ok(())
}

#[tokio::test]
async fn trace_delete_is_idempotent_and_preserves_other_projects() -> TestResult {
    let lab = Lab::start().await?;
    insert_root(&lab, PROJECT_A, "trace-a", "root-a", "thread-a").await?;
    insert_usage(&lab, PROJECT_A, "a-metric", "trace-a", "a-usage", 7).await?;

    let deleted = lab
        .post(
            PROJECT_B,
            "/api/observability/traces/delete",
            json!({"traceIds":["trace-a","missing"]}),
        )
        .await?;
    assert_eq!(deleted, json!({"success":true}));

    let detail = lab
        .get(PROJECT_A, "/api/observability/traces/trace-a")
        .await?;
    assert_eq!(ids(&detail, "spans", "spanId")?, ["root-a"]);
    let stored: Option<(Option<Uuid>, Value)> = sqlx::query_as(
        "SELECT project_id, payload FROM scarlett_observability_events WHERE kind='metric' AND id='a-metric'",
    )
    .fetch_optional(lab.pool())
    .await?;
    let (project, payload) = stored.ok_or("project A metric was deleted")?;
    assert_eq!(project, Some(PROJECT_A));
    assert_eq!(payload["value"], 7);
    let b = lab.get(PROJECT_B, "/api/observability/traces").await?;
    assert_eq!(b["pagination"]["total"], 0);
    Ok(())
}

#[tokio::test]
async fn signal_writes_reject_a_foreign_trace_without_blocking_new_ids() -> TestResult {
    let lab = Lab::start().await?;
    insert_root(&lab, PROJECT_A, "trace-a", "root-a", "thread-a").await?;
    insert_signal(
        lab.pool(),
        Some(PROJECT_A),
        "score",
        "a-score",
        HOUR_0,
        json!({"traceId":"trace-a","spanId":"root-a","scorerId":"acc","score":1,
               "organizationId":"local","userId":"local"}),
    )
    .await?;
    insert_signal(
        lab.pool(),
        Some(PROJECT_A),
        "feedback",
        "a-feedback",
        HOUR_0,
        json!({"feedbackId":"a-feedback","traceId":"trace-a","feedbackType":"rating",
               "value":1,"timestamp":HOUR_0,"organizationId":"local","userId":"local"}),
    )
    .await?;

    let score = |id: &str, trace: &str| {
        json!({"score":{"scoreId":id,"traceId":trace,"spanId":"root-a","scorerId":"acc",
               "score":9,"timestamp":HOUR_1}})
    };
    let foreign = lab
        .send(
            Method::POST,
            PROJECT_B,
            "/api/observability/scores",
            Some(score("b-score", "trace-a")),
        )
        .await?;
    assert_eq!(foreign.0, StatusCode::NOT_FOUND);
    assert_eq!(foreign.1, json!({"error":"Score not found"}));

    let feedback = |id: &str, trace: &str| {
        json!({"feedback":{"feedbackId":id,"traceId":trace,"feedbackType":"rating",
               "value":1,"timestamp":HOUR_1}})
    };
    let foreign = lab
        .send(
            Method::POST,
            PROJECT_B,
            "/api/observability/feedback",
            Some(feedback("b-feedback", "trace-a")),
        )
        .await?;
    assert_eq!(foreign.0, StatusCode::NOT_FOUND);
    assert_eq!(foreign.1, json!({"error":"Feedback not found"}));

    let accepted = lab
        .send(
            Method::POST,
            PROJECT_B,
            "/api/observability/scores",
            Some(score("b-fresh", "trace-fresh")),
        )
        .await?;
    assert_eq!(accepted.0, StatusCode::OK, "{accepted:?}");

    let replaced = lab
        .send(
            Method::PUT,
            PROJECT_B,
            "/api/observability/feedback/a-feedback",
            Some(feedback("a-feedback", "trace-a")),
        )
        .await?;
    assert_eq!(replaced.0, StatusCode::NOT_FOUND, "{replaced:?}");
    assert_eq!(replaced.1, json!({"error":"Feedback not found"}));

    for (kind, id) in [("score", "b-score"), ("feedback", "b-feedback")] {
        let stored: Option<Value> = sqlx::query_scalar(
            "SELECT payload FROM scarlett_observability_events WHERE kind=$1 AND id=$2",
        )
        .bind(kind)
        .bind(id)
        .fetch_optional(lab.pool())
        .await?;
        assert!(stored.is_none(), "{kind} {id} must not be persisted");
    }
    let original: Value = sqlx::query_scalar(
        "SELECT payload FROM scarlett_observability_events WHERE kind='score' AND id='a-score'",
    )
    .fetch_one(lab.pool())
    .await?;
    assert_eq!(original["score"], 1);
    assert_eq!(original["traceId"], "trace-a");
    let original_feedback: Value = sqlx::query_scalar(
        "SELECT payload FROM scarlett_observability_events WHERE kind='feedback' AND id='a-feedback'",
    )
    .fetch_one(lab.pool())
    .await?;
    assert_eq!(original_feedback["value"], 1);
    let span: String =
        sqlx::query_scalar("SELECT name FROM scarlett_ai_spans WHERE \"traceId\"='trace-a'")
            .fetch_one(lab.pool())
            .await?;
    assert_eq!(span, "root-root-a");
    let fresh_project: Uuid = sqlx::query_scalar(
        "SELECT project_id FROM scarlett_observability_events WHERE kind='score' AND id='b-fresh'",
    )
    .fetch_one(lab.pool())
    .await?;
    assert_eq!(fresh_project, PROJECT_B);
    Ok(())
}

#[tokio::test]
async fn trace_span_thread_queries_and_aggregates_stay_in_their_project() -> TestResult {
    let lab = Lab::start().await?;
    for (project, span, value) in [(PROJECT_A, "root-a", 900), (PROJECT_B, "root-b", 5)] {
        insert_root(&lab, project, "shared-trace", span, "shared-thread").await?;
        insert_usage(
            &lab,
            project,
            &format!("metric-{span}"),
            "shared-trace",
            "shared-usage",
            value,
        )
        .await?;
    }

    for (project, root) in [(PROJECT_A, "root-a"), (PROJECT_B, "root-b")] {
        let traces = lab
            .post(
                project,
                "/api/observability/traces/query",
                json!({"rootSource":"legacy","timeRange":range()}),
            )
            .await?;
        let rows = traces["traces"].as_array().ok_or("traces array")?;
        assert_eq!(rows.len(), 1, "{traces}");
        assert_eq!(rows[0]["traceId"], "shared-trace");
        assert_eq!(rows[0]["rootSpanId"], root);

        let spans = lab
            .post(
                project,
                "/api/observability/spans/query",
                json!({"timeRange":range()}),
            )
            .await?;
        assert_eq!(ids(&spans, "spans", "spanId")?, [root]);

        let threads = lab
            .post(
                project,
                "/api/observability/threads/query",
                json!({"timeRange":{"traces":range()}}),
            )
            .await?;
        let rows = threads["threads"].as_array().ok_or("threads array")?;
        assert_eq!(rows.len(), 1, "{threads}");
        assert_eq!(rows[0]["threadId"], "shared-thread");
        assert_eq!(rows[0]["traceCount"], 1);

        let aggregate = lab
            .post(
                project,
                "/api/observability/traces/aggregate",
                json!({"timeRange":range(),"measures":["count","tokens.input.sum"]}),
            )
            .await?;
        assert_eq!(aggregate["rows"][0]["measures"]["count"], 1, "{aggregate}");
        let expected = if project == PROJECT_A { 900 } else { 5 };
        assert_eq!(
            aggregate["rows"][0]["measures"]["tokens.input.sum"], expected,
            "usage metrics must not join across projects: {aggregate}"
        );

        let spans = lab
            .post(
                project,
                "/api/observability/spans/aggregate",
                json!({"timeRange":range(),"measures":["count"]}),
            )
            .await?;
        assert_eq!(spans["rows"][0]["measures"]["count"], 1, "{spans}");
    }
    Ok(())
}

#[tokio::test]
async fn trace_delta_poll_never_reports_another_projects_spans() -> TestResult {
    let lab = Lab::start().await?;
    let bootstrap = "/api/observability/traces?mode=delta";
    let a = lab.get(PROJECT_A, bootstrap).await?;
    let b = lab.get(PROJECT_B, bootstrap).await?;
    let a_cursor = a["deltaCursor"].as_str().ok_or("A deltaCursor")?.to_owned();
    let b_cursor = b["deltaCursor"].as_str().ok_or("B deltaCursor")?.to_owned();

    insert_root(&lab, PROJECT_A, "trace-a", "root-a", "thread-a").await?;

    let polled = lab
        .get(
            PROJECT_B,
            &format!("/api/observability/traces?mode=delta&after={b_cursor}"),
        )
        .await?;
    assert_eq!(polled["spans"], json!([]), "{polled}");

    let polled = lab
        .get(
            PROJECT_A,
            &format!("/api/observability/traces?mode=delta&after={a_cursor}"),
        )
        .await?;
    let rows = polled["spans"].as_array().ok_or("delta spans array")?;
    assert_eq!(rows.len(), 1, "{polled}");
    assert_eq!(rows[0]["traceId"], "trace-a");
    assert_eq!(rows[0]["spanId"], "root-a");
    Ok(())
}
