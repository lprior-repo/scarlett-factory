use super::*;

async fn lists(signal: &str, id: &str, filters: &[(&str, &[&str])]) -> TestResult {
    let lab = Lab::seeded().await?;
    let path = format!("/api/observability/{signal}");
    let page = lab
        .get(PROJECT_A, &format!("{path}?perPage=2&direction=ASC"))
        .await?;
    let mut ids = field_values(&page, signal, id)?;
    let total = if signal == "feedback" { 4 } else { 3 };
    assert_eq!(
        page["pagination"],
        json!({"page":0,"perPage":2,"total":total,"hasMore":true})
    );
    let rest = lab
        .get(PROJECT_A, &format!("{path}?perPage=2&page=1&direction=ASC"))
        .await?;
    ids.extend(field_values(&rest, signal, id)?);
    assert_eq!(rest["pagination"]["hasMore"], false);
    let kind = id.strip_suffix("Id").ok_or("unexpected id field")?;
    let mut expected: Vec<String> = (1..=3).map(|index| format!("a-{kind}-{index}")).collect();
    if signal == "feedback" {
        expected.insert(1, "a-feedback-text".to_owned());
    }
    assert_eq!(ids, expected);
    for (filter, expected) in filters {
        let found = lab.get(PROJECT_A, &format!("{path}?{filter}")).await?;
        assert_eq!(field_values(&found, signal, id)?, *expected, "{filter}");
        assert_eq!(found["pagination"]["total"], expected.len(), "{filter}");
    }
    Ok(())
}

#[tokio::test]
async fn metric_list_pages_one_project() -> TestResult {
    lists(
        "metrics",
        "metricId",
        &[
            ("environment=staging", &["a-metric-3"]),
            ("environment=foreign", &[]),
        ],
    )
    .await
}

#[tokio::test]
async fn log_list_pages_one_project() -> TestResult {
    lists(
        "logs",
        "logId",
        &[("level=error", &["a-log-2"]), ("environment=foreign", &[])],
    )
    .await
}

#[tokio::test]
async fn score_list_pages_one_project() -> TestResult {
    lists(
        "scores",
        "scoreId",
        &[
            ("scorerId=acc", &["a-score-3", "a-score-2", "a-score-1"]),
            ("environment=foreign", &[]),
        ],
    )
    .await
}

#[tokio::test]
async fn feedback_list_pages_one_project() -> TestResult {
    lists(
        "feedback",
        "feedbackId",
        &[
            ("reviewStatus=reviewed", &["a-feedback-text"]),
            ("environment=foreign", &[]),
        ],
    )
    .await
}

#[tokio::test]
async fn score_detail_hides_other_projects() -> TestResult {
    let lab = Lab::seeded().await?;
    let found = lab
        .get(PROJECT_A, "/api/observability/scores/a-score-2")
        .await?;
    assert_eq!(found["score"]["scoreId"], "a-score-2");
    assert_eq!(found["score"]["score"], 2);
    for id in ["b-score-2", "n-score-2", "nope"] {
        let hidden = lab
            .get(PROJECT_A, &format!("/api/observability/scores/{id}"))
            .await?;
        assert_eq!(hidden, json!({"score":null}), "{id}");
    }
    Ok(())
}

#[tokio::test]
async fn feedback_detail_hides_other_projects() -> TestResult {
    let lab = Lab::seeded().await?;
    let found = lab
        .get(PROJECT_A, "/api/observability/feedback/a-feedback-2")
        .await?;
    assert_eq!(found["feedback"]["feedbackId"], "a-feedback-2");
    assert_eq!(found["feedback"]["value"], 3);
    assert_eq!(found["feedback"]["reviewStatus"], "needs-review");
    for id in ["b-feedback-2", "n-feedback-2", "nope"] {
        let hidden = lab
            .get(PROJECT_A, &format!("/api/observability/feedback/{id}"))
            .await?;
        assert_eq!(hidden, json!({"feedback":null}), "{id}");
    }
    Ok(())
}

async fn stored(lab: &Lab, kind: &str, id: &str) -> TestResult<Option<(Option<Uuid>, Value)>> {
    Ok(sqlx::query_as(
        "SELECT project_id, payload FROM scarlett_observability_events WHERE kind=$1 AND id=$2",
    )
    .bind(kind)
    .bind(id)
    .fetch_optional(lab.pool())
    .await?)
}

#[tokio::test]
async fn score_create_stores_the_project_and_reposts_only_within_it() -> TestResult {
    const PATH: &str = "/api/observability/scores";
    let lab = Lab::start().await?;
    let body = |score: i64, timestamp: &str| {
        json!({"score":{"scoreId":"s1","traceId":"t1","spanId":"sp1","scorerId":"acc","score":score,
            "timestamp":timestamp,"organizationId":"intruder","userId":"intruder"}})
    };
    let created = lab.post(PROJECT_A, PATH, body(1, HOUR_0)).await?;
    assert_eq!(
        created,
        json!({"success":true,"data":{"scoreId":"s1","traceId":"t1","spanId":"sp1","timestamp":HOUR_0}})
    );
    let replaced = lab.post(PROJECT_A, PATH, body(2, HOUR_1)).await?;
    assert_eq!(replaced["data"]["timestamp"], HOUR_1);
    let denied = lab
        .send(Method::POST, PROJECT_B, PATH, Some(body(9, HOUR_1)))
        .await?;
    assert_eq!(
        denied,
        (StatusCode::NOT_FOUND, json!({"error":"Score not found"}))
    );
    let (project, payload) = stored(&lab, "score", "s1").await?.ok_or("missing score")?;
    assert_eq!(project, Some(PROJECT_A));
    assert_eq!(payload["score"], 2);
    assert_eq!(payload["organizationId"], "local");
    assert_eq!(payload["userId"], "local");
    let listed = lab.get(PROJECT_A, PATH).await?;
    assert_eq!(listed["pagination"]["total"], 1);
    Ok(())
}

fn feedback(id: &str, trace: &str, value: i64, timestamp: &str) -> Value {
    json!({"feedback":{"feedbackId":id,"traceId":trace,"feedbackType":"rating","value":value,"timestamp":timestamp}})
}

#[tokio::test]
async fn feedback_create_keeps_the_first_record_of_its_project() -> TestResult {
    const PATH: &str = "/api/observability/feedback";
    let lab = Lab::start().await?;
    let accepted = json!({"success":true,"data":{"feedbackId":"f1","traceId":"t1","spanId":null,"timestamp":HOUR_0}});
    for body in [
        feedback("f1", "t1", 5, HOUR_0),
        feedback("f1", "t1", 1, HOUR_1),
    ] {
        assert_eq!(lab.post(PROJECT_A, PATH, body).await?, accepted);
    }
    let conflict = lab
        .send(
            Method::POST,
            PROJECT_A,
            PATH,
            Some(feedback("f1", "t2", 1, HOUR_0)),
        )
        .await?;
    assert_eq!(
        conflict,
        (
            StatusCode::CONFLICT,
            json!({"error":"Feedback already exists for a different trace"})
        )
    );
    let denied = lab
        .send(
            Method::POST,
            PROJECT_B,
            PATH,
            Some(feedback("f1", "t1", 1, HOUR_0)),
        )
        .await?;
    assert_eq!(
        denied,
        (StatusCode::NOT_FOUND, json!({"error":"Feedback not found"}))
    );
    let (project, payload) = stored(&lab, "feedback", "f1")
        .await?
        .ok_or("missing feedback")?;
    assert_eq!(project, Some(PROJECT_A));
    assert_eq!(payload["value"], 5);
    assert_eq!(payload["reviewStatus"], "needs-review");
    Ok(())
}

#[tokio::test]
async fn feedback_replace_is_limited_to_its_project() -> TestResult {
    const PATH: &str = "/api/observability/feedback/f1";
    let lab = Lab::start().await?;
    lab.post(
        PROJECT_A,
        "/api/observability/feedback",
        feedback("f1", "t1", 5, HOUR_0),
    )
    .await?;
    for (project, body, expected) in [
        (
            PROJECT_A,
            feedback("f1", "t1", 3, HOUR_0),
            (
                StatusCode::OK,
                json!({"success":true,"data":{"feedbackId":"f1","traceId":"t1","spanId":null,"timestamp":HOUR_0}}),
            ),
        ),
        (
            PROJECT_A,
            feedback("f2", "t1", 4, HOUR_0),
            (
                StatusCode::BAD_REQUEST,
                json!({"error":"URL and body feedbackId must match"}),
            ),
        ),
        (
            PROJECT_A,
            feedback("f1", "t1", 4, HOUR_1),
            (
                StatusCode::CONFLICT,
                json!({"error":"Feedback replacement must preserve the original traceId and timestamp"}),
            ),
        ),
        (
            PROJECT_B,
            feedback("f1", "t1", 4, HOUR_0),
            (StatusCode::NOT_FOUND, json!({"error":"Feedback not found"})),
        ),
    ] {
        let actual = lab.send(Method::PUT, project, PATH, Some(body)).await?;
        assert_eq!(actual, expected);
    }
    let (project, payload) = stored(&lab, "feedback", "f1")
        .await?
        .ok_or("missing feedback")?;
    assert_eq!(project, Some(PROJECT_A));
    assert_eq!(payload["value"], 3);
    Ok(())
}

async fn deletes(signal: &str, kind: &str) -> TestResult {
    let lab = Lab::seeded().await?;
    let path = format!("/api/observability/{signal}");
    let ids: Vec<String> = ["a", "b", "n", "foreign-user"]
        .iter()
        .map(|prefix| format!("{prefix}-{kind}-1"))
        .collect();
    insert_signal(
        lab.pool(),
        Some(PROJECT_A),
        kind,
        &format!("foreign-user-{kind}-1"),
        HOUR_0,
        json!({"userId":"another-user"}),
    )
    .await?;
    let response = lab
        .send(
            Method::DELETE,
            PROJECT_A,
            &path,
            Some(json!({format!("{kind}Ids"):ids})),
        )
        .await?;
    assert_eq!(response, (StatusCode::OK, json!({"success":true})));
    let mut remaining: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM scarlett_observability_events WHERE kind=$1 AND id=ANY($2)",
    )
    .bind(kind)
    .bind(&ids)
    .fetch_all(lab.pool())
    .await?;
    remaining.sort();
    let mut expected = ids[1..].to_vec();
    expected.sort();
    assert_eq!(remaining, expected);
    assert!(stored(&lab, kind, &format!("a-{kind}-2")).await?.is_some());
    assert!(
        stored(&lab, kind, &format!("foreign-user-{kind}-1"))
            .await?
            .is_some()
    );
    Ok(())
}

#[tokio::test]
async fn score_delete_leaves_other_projects() -> TestResult {
    deletes("scores", "score").await
}

#[tokio::test]
async fn feedback_delete_leaves_other_projects() -> TestResult {
    deletes("feedback", "feedback").await
}

#[tokio::test]
async fn feedback_review_status_is_limited_to_its_project() -> TestResult {
    let lab = Lab::seeded().await?;
    let path = |id: &str| format!("/api/observability/feedback/{id}/review-status");
    let reviewed = json!({"reviewStatus":"reviewed"});
    let (status, body) = lab
        .send(
            Method::PATCH,
            PROJECT_A,
            &path("a-feedback-1"),
            Some(reviewed.clone()),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["feedbackId"], "a-feedback-1");
    assert_eq!(body["reviewStatus"], "reviewed");
    for id in ["b-feedback-1", "n-feedback-1", "nope"] {
        let denied = lab
            .send(Method::PATCH, PROJECT_A, &path(id), Some(reviewed.clone()))
            .await?;
        assert_eq!(
            denied,
            (StatusCode::NOT_FOUND, json!({"error":"Feedback not found"})),
            "{id}"
        );
    }
    let (_, foreign) = stored(&lab, "feedback", "b-feedback-1")
        .await?
        .ok_or("missing feedback")?;
    assert_eq!(foreign.get("reviewStatus"), None);
    Ok(())
}

#[tokio::test]
async fn one_transaction_delivers_each_signal_once_across_pages_and_a_restart() -> TestResult {
    for (signal, kind) in [
        ("metrics", "metric"),
        ("logs", "log"),
        ("scores", "score"),
        ("feedback", "feedback"),
    ] {
        let lab = Lab::start().await?;
        let path = format!("/api/observability/{signal}?mode=delta");
        let start = lab.get(PROJECT_A, &path).await?;
        assert_eq!(start[signal], json!([]));
        let mut cursor = cursor(&start)?;
        let mut transaction = lab.pool().begin().await?;
        for (project, id) in [
            (PROJECT_A, "first"),
            (PROJECT_B, "foreign"),
            (PROJECT_A, "second"),
        ] {
            insert_signal(
                &mut *transaction,
                Some(project),
                kind,
                id,
                HOUR_0,
                json!({}),
            )
            .await?;
        }
        transaction.commit().await?;
        for (expected, more) in [
            (&["first"][..], true),
            (&["second"][..], false),
            (&[][..], false),
        ] {
            let router = router_for(&lab.fixture)
                .await?
                .layer(Extension(RequireProjectForTest));
            let page = ok(send(
                &router,
                Method::GET,
                &format!("{path}&limit=1&after={cursor}"),
                Some(&PROJECT_A.to_string()),
                None,
            )
            .await?)?;
            assert_eq!(field_values(&page, signal, &format!("{kind}Id"))?, expected);
            assert_eq!(page["delta"], json!({"limit":1,"hasMore":more}), "{signal}");
            cursor = self::cursor(&page)?;
        }
    }
    Ok(())
}

fn cursor(body: &Value) -> TestResult<String> {
    Ok(body["deltaCursor"]
        .as_str()
        .ok_or("missing delta cursor")?
        .to_owned())
}

#[tokio::test]
async fn log_transports_name_the_local_store() -> TestResult {
    let lab = Lab::start().await?;
    assert_eq!(
        lab.get(PROJECT_A, "/api/logs/transports").await?,
        json!({"transports":["postgres"]})
    );
    Ok(())
}

#[tokio::test]
async fn transport_logs_page_one_project() -> TestResult {
    let lab = Lab::seeded().await?;
    for (query, total, more, messages) in [
        ("perPage=2", 3, true, &["a line 3", "a line 2"][..]),
        ("perPage=2&page=2", 3, false, &["a line 1"][..]),
        ("logLevel=error", 1, false, &["a line 2"][..]),
        ("filters=environment:foreign", 0, false, &[][..]),
    ] {
        let body = lab
            .get(
                PROJECT_A,
                &format!("/api/logs?transportId=postgres&{query}"),
            )
            .await?;
        assert_eq!(field_values(&body, "logs", "msg")?, messages, "{query}");
        assert_eq!(body["total"], total, "{query}");
        assert_eq!(body["hasMore"], more, "{query}");
    }
    Ok(())
}

#[tokio::test]
async fn transport_run_logs_page_one_project() -> TestResult {
    let lab = Lab::seeded().await?;
    for (run, messages) in [
        ("run-1", &["a line 3", "a line 1"][..]),
        ("run-0", &["a line 2"][..]),
        ("run-9", &[][..]),
    ] {
        let body = lab
            .get(PROJECT_A, &format!("/api/logs/{run}?transportId=postgres"))
            .await?;
        assert_eq!(field_values(&body, "logs", "msg")?, messages, "{run}");
        assert_eq!(body["total"], messages.len(), "{run}");
    }
    Ok(())
}
