use super::*;
use crate::units::observability_traces::delta_tests::router_without_local_store;

#[tokio::test]
async fn unavailable_store_refuses_mutations_without_touching_events_or_spans() -> TestResult {
    let fx = fixture().await?;
    let router = router_without_local_store(&fx);
    sqlx::query(r#"INSERT INTO scarlett_ai_spans ("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt",project_id) VALUES ('keep','root','keep','agent_run',false,now(),now(),'00000000-0000-4000-8000-000000000001')"#).execute(&fx.pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_observability_events(kind,id,payload,timestamp,project_id) VALUES ('feedback','prior','{"feedbackId":"prior","traceId":"keep","feedbackType":"rating","value":1}',now(),'00000000-0000-4000-8000-000000000001'),('score','old','{"scoreId":"old","traceId":"keep","score":1}',now(),'00000000-0000-4000-8000-000000000001')"#).execute(&fx.pool).await?;
    let domain = json!({"error":"Observability storage domain is not available"});
    for (method, route, body) in [
        (
            Method::POST,
            "scores",
            json!({"score":{"scoreId":"new","traceId":"keep","scorerId":"quality","score":0.5}}),
        ),
        (
            Method::POST,
            "feedback",
            json!({"feedback":{"feedbackId":"new","traceId":"keep","feedbackType":"rating","value":3}}),
        ),
        (
            Method::PUT,
            "feedback/prior",
            json!({"feedback":{"feedbackId":"prior","traceId":"keep","feedbackType":"rating","value":5}}),
        ),
        (
            Method::PATCH,
            "feedback/prior/review-status",
            json!({"reviewStatus":"approved"}),
        ),
        (Method::DELETE, "feedback", json!({"feedbackIds":["prior"]})),
        (Method::DELETE, "scores", json!({"scoreIds":["old"]})),
        (Method::POST, "traces/delete", json!({"traceIds":["keep"]})),
        (
            Method::POST,
            "traces/score",
            json!({"scorerName":"quality","targets":[{"traceId":"keep"}]}),
        ),
    ] {
        let (status, answer) = send(
            &router,
            method,
            &format!("/api/observability/{route}"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{route}: {answer}");
        if route == "traces/score" {
            assert_eq!(
                answer,
                json!({"error":"Trace scoring is not supported by this storage configuration"})
            );
        } else {
            assert_eq!(answer, domain, "{route}");
        }
    }
    let persisted: Value = sqlx::query_scalar(
        "SELECT jsonb_object_agg(id,payload) FROM scarlett_observability_events",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        persisted,
        json!({"prior":{"feedbackId":"prior","traceId":"keep","feedbackType":"rating","value":1},"old":{"scoreId":"old","traceId":"keep","score":1}})
    );
    let root: String =
        sqlx::query_scalar(r#"SELECT "spanId" FROM scarlett_ai_spans WHERE "traceId"='keep'"#)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(root, "root");
    Ok(())
}

#[tokio::test]
async fn unavailable_store_distinguishes_thread_and_span_contracts() -> TestResult {
    let fx = fixture().await?;
    let router = router_without_local_store(&fx);
    let range = json!({"from":"2026-02-10T00:00:00Z","to":"2026-02-10T01:00:00Z"});
    for (route, body, expected) in [
        (
            "threads/query",
            json!({"timeRange":{"traces":range},"page":{"limit":10}}),
            json!({"error":"Observability storage domain is not available"}),
        ),
        (
            "spans/aggregate",
            json!({
                "timeRange": range,
                "groupBy": ["provider", "model"],
                "measures": ["count", "tokens.input.sum", "tokens.output.sum", "cost.sum", "errorCount"],
                "orderBy": {"field": "cost.sum", "direction": "desc"},
                "limit": 100
            }),
            json!({"code":"SPAN_AGGREGATE_UNSUPPORTED","message":"Observability storage domain is not available"}),
        ),
    ] {
        let (status, answer) = send(
            &router,
            Method::POST,
            &format!("/api/observability/{route}"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{route}: {answer}");
        assert_eq!(answer, expected, "{route}");
    }
    Ok(())
}
