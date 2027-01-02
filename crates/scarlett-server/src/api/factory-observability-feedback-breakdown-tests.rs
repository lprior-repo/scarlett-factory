use std::{error::Error, sync::LazyLock, time::Duration};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::time::timeout;
use tower::ServiceExt as _;

const PATH: &str = "/api/observability/feedback/breakdown";
const LIMIT: Duration = Duration::from_secs(8);
const AGGREGATION_ISSUE: &str = "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const REVIEW_STATUS_ISSUE: &str = "Invalid option: expected one of \"needs-review\"|\"reviewed\"";
type TestResult<T> = Result<T, Box<dyn Error>>;

static SERIAL: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

struct Fixture {
    db: ReplayDb,
    pool: PgPool,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        crate::units::observability_store::install_for_test(&pool).await?;
        Ok(Self { db, pool })
    }

    fn router(&self, enable: bool) -> Router {
        let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
            &self.db.url(),
        );
        self.router_with_pool(enable, storage.pool)
    }

    fn router_with_pool(&self, enable: bool, pool: PgPool) -> Router {
        let mut storage =
            crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
                &self.db.url(),
            );
        storage.pool = pool;
        let router = crate::units::test_app(storage);
        if enable {
            router.layer(Extension(
                crate::units::observability_store::LocalObservabilityForTest,
            ))
        } else {
            router
        }
    }

    async fn event(&self, kind: &str, id: &str, timestamp: &str, payload: Value) -> TestResult<()> {
        sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) VALUES ($1,$2,$3::text::timestamptz,$4,$5)")
            .bind(kind).bind(id).bind(timestamp).bind(payload)
            .bind(crate::units::observability_store::FIXTURE_PROJECT)
            .execute(&self.pool).await?;
        Ok(())
    }
}

async fn send(router: &Router, raw: Body) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(PATH)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::CONTENT_TYPE, "application/json")
        .body(raw)?;
    let response = timeout(LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = timeout(LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let value = serde_json::from_slice(&bytes)
        .map_err(|err| format!("{status}: {err}: {}", String::from_utf8_lossy(&bytes)))?;
    Ok((status, value))
}

async fn breakdown(router: &Router, body: Value) -> TestResult<Value> {
    let (status, result) = send(router, Body::from(body.to_string())).await?;
    assert_eq!(status, StatusCode::OK, "{body} -> {result}");
    Ok(result)
}

struct ScopedFeedbackBreakdownFixture {
    db: ReplayDb,
    pool: PgPool,
}

impl ScopedFeedbackBreakdownFixture {
    async fn start() -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        crate::units::observability_store::install_for_test(&pool).await?;
        Ok(Self { db, pool })
    }

    fn router(&self) -> Router {
        let mut storage =
            crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
                &self.db.url(),
            );
        storage.pool = self.pool.clone();
        crate::units::test_app(storage).layer(Extension(
            crate::units::observability_store::LocalObservabilityForTest,
        ))
    }

    async fn record(
        &self,
        id: &str,
        organization_id: Option<&str>,
        user_id: Option<&str>,
        value: f64,
    ) -> TestResult<()> {
        let mut payload = feedback(json!(value));
        if let Some(organization_id) = organization_id {
            payload["organizationId"] = json!(organization_id);
        }
        if let Some(user_id) = user_id {
            payload["userId"] = json!(user_id);
        }
        sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) VALUES ('feedback',$1,'2026-02-10T12:00:00Z',$2,$3)")
            .bind(id)
            .bind(payload)
            .bind(crate::units::observability_store::FIXTURE_PROJECT)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
fn feedback(value: Value) -> Value {
    json!({"feedbackType":"rating", "feedbackSource":"offline", "executionSource":"offline", "value":value, "tags":["release","review"], "metadata":{"detail":{"ok":true},"nullable":null}})
}

fn group(result: &Value, index: usize) -> &Value {
    let groups = result["groups"]
        .as_array()
        .unwrap_or_else(|| panic!("missing groups in {result}"));
    groups
        .get(index)
        .unwrap_or_else(|| panic!("missing group {index} in {result}"))
}

#[tokio::test]
async fn mounted_scoped_numeric_feedback_breakdown_returns_only_requested_local_rows()
-> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let fixture = ScopedFeedbackBreakdownFixture::start().await?;
    let router = fixture.router();
    fixture
        .record("scope-local", Some("local"), Some("local"), 7.0)
        .await?;
    fixture
        .record("scope-other-user", Some("local"), Some("other-user"), 101.0)
        .await?;
    fixture
        .record(
            "scope-other-organization",
            Some("other-org"),
            Some("local"),
            103.0,
        )
        .await?;
    fixture.record("scope-orphan", None, None, 211.0).await?;

    let baseline = breakdown(
        &router,
        json!({
            "feedbackType":"rating",
            "groupBy":["feedbackType"],
            "aggregation":"sum"
        }),
    )
    .await?;
    assert_eq!(group(&baseline, 0)["value"], json!(218));

    let local = breakdown(
        &router,
        json!({
            "feedbackType":"rating",
            "groupBy":["feedbackType"],
            "aggregation":"sum",
            "filters":{"organizationId":"local","userId":"local"}
        }),
    )
    .await?;
    assert_eq!(local["groups"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        group(&local, 0)["dimensions"]["feedbackType"],
        json!("rating")
    );
    assert_eq!(group(&local, 0)["value"], json!(7));

    for filters in [
        json!({"organizationId":"local","userId":"other-user"}),
        json!({"organizationId":"other-org","userId":"local"}),
    ] {
        let result = breakdown(
            &router,
            json!({
                "feedbackType":"rating",
                "groupBy":["feedbackType"],
                "aggregation":"sum",
                "filters":filters
            }),
        )
        .await?;
        assert_eq!(result["groups"].as_array().map(Vec::len), Some(0));
    }
    Ok(())
}

#[tokio::test]
async fn multiple_groups_sum_orders_by_value_desc_with_nulls_last_and_excludes_foreign_scope()
-> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T12:00:00Z";
    for (id, env, value) in [
        ("p1", json!("prod"), 5.0),
        ("p2", json!("prod"), 3.0),
        ("s1", json!("staging"), 7.0),
        ("d1", json!("dev"), 2.0),
        ("n1", Value::Null, 1.0),
    ] {
        let mut payload = feedback(json!(value));
        payload["environment"] = env;
        f.event("feedback", id, time, payload).await?;
    }
    let mut foreign_org = feedback(json!(100.0));
    foreign_org["environment"] = json!("prod");
    foreign_org["organizationId"] = json!("other-org");
    f.event("feedback", "foreign-org", time, foreign_org)
        .await?;
    let mut foreign_user = feedback(json!(100.0));
    foreign_user["environment"] = json!("prod");
    foreign_user["userId"] = json!("other-user");
    f.event("feedback", "foreign-user", time, foreign_user)
        .await?;

    let result = breakdown(
        &router,
        json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(4));
    assert_eq!(
        group(&result, 0)["dimensions"]["environment"],
        json!("prod")
    );
    assert_eq!(group(&result, 0)["value"], json!(8));
    assert_eq!(
        group(&result, 1)["dimensions"]["environment"],
        json!("staging")
    );
    assert_eq!(group(&result, 1)["value"], json!(7));
    assert_eq!(group(&result, 2)["dimensions"]["environment"], json!("dev"));
    assert_eq!(group(&result, 2)["value"], json!(2));
    assert_eq!(group(&result, 3)["dimensions"]["environment"], Value::Null);
    assert_eq!(group(&result, 3)["value"], json!(1));
    Ok(())
}

#[tokio::test]
async fn null_and_empty_dimensions_map_to_null_and_value_number_renders_js_number_string()
-> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T12:00:00Z";
    for (id, env, value) in [
        ("empty", json!(""), 4.0),
        ("missing", Value::Null, 3.0),
        ("prod", json!("prod"), 10.0),
    ] {
        let mut payload = feedback(json!(value));
        payload["environment"] = env;
        f.event("feedback", id, time, payload).await?;
    }
    let result = breakdown(
        &router,
        json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        group(&result, 0)["dimensions"]["environment"],
        json!("prod")
    );
    assert_eq!(group(&result, 0)["value"], json!(10));
    assert_eq!(group(&result, 1)["dimensions"]["environment"], Value::Null);
    assert_eq!(group(&result, 1)["value"], json!(4));
    assert_eq!(group(&result, 2)["dimensions"]["environment"], Value::Null);
    assert_eq!(group(&result, 2)["value"], json!(3));

    let value_result = breakdown(
        &router,
        json!({"feedbackType":"rating","groupBy":["valueNumber"],"aggregation":"sum"}),
    )
    .await?;
    let mut seen = Vec::new();
    for index in 0..value_result["groups"].as_array().map_or(0, |a| a.len()) {
        seen.push(group(&value_result, index)["dimensions"]["valueNumber"].clone());
    }
    assert!(seen.contains(&json!("10")), "{seen:?}");
    assert!(seen.iter().all(|v| v.is_string()), "{seen:?}");
    Ok(())
}

#[tokio::test]
async fn grouped_feedback_id_uses_the_storage_record_identity() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let mut first = feedback(json!(2.0));
    first["feedbackId"] = json!("payload-id");
    f.event("feedback", "db-id-1", "2026-02-10T12:00:00Z", first)
        .await?;
    let mut second = feedback(json!(3.0));
    second["feedbackId"] = json!("payload-id");
    f.event("feedback", "db-id-2", "2026-02-10T12:00:01Z", second)
        .await?;

    let result = breakdown(
        &router,
        json!({
            "feedbackType":"rating",
            "groupBy":["feedbackId"],
            "aggregation":"sum"
        }),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        group(&result, 0)["dimensions"]["feedbackId"],
        json!("db-id-2")
    );
    assert_eq!(group(&result, 0)["value"], json!(3));
    assert_eq!(
        group(&result, 1)["dimensions"]["feedbackId"],
        json!("db-id-1")
    );
    assert_eq!(group(&result, 1)["value"], json!(2));
    Ok(())
}

#[tokio::test]
async fn filters_combine_timestamp_range_execution_source_and_tags() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "feedback",
        "match",
        "2026-02-10T05:00:00Z",
        feedback(json!(6.0)),
    )
    .await?;
    f.event(
        "feedback",
        "too-old",
        "2026-02-09T05:00:00Z",
        feedback(json!(100.0)),
    )
    .await?;
    let mut wrong_exec = feedback(json!(100.0));
    wrong_exec["executionSource"] = json!("online");
    f.event("feedback", "wrong-exec", "2026-02-10T05:00:00Z", wrong_exec)
        .await?;
    let mut wrong_tags = feedback(json!(100.0));
    wrong_tags["tags"] = json!(["review"]);
    f.event("feedback", "wrong-tags", "2026-02-10T05:00:00Z", wrong_tags)
        .await?;

    let result = breakdown(
        &router,
        json!({
            "feedbackType":"rating",
            "groupBy":["environment"],
            "aggregation":"sum",
            "filters":{
                "timestamp":{"start":"2026-02-10T00:00:00Z","end":"2026-02-11T00:00:00Z"},
                "executionSource":"offline",
                "tags":["release","review"]
            }
        }),
    )
    .await?;
    assert_eq!(group(&result, 0)["value"], json!(6));
    assert_eq!(group(&result, 0)["dimensions"]["environment"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn string_values_are_excluded_and_review_user_source_filters_apply() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T12:00:00Z";
    let mut reviewed = feedback(json!(5.0));
    reviewed["reviewStatus"] = json!("reviewed");
    reviewed["feedbackSource"] = json!("survey");
    reviewed["feedbackUserId"] = json!("u1");
    f.event("feedback", "reviewed", time, reviewed).await?;
    let mut pending = feedback(json!(100.0));
    pending["feedbackSource"] = json!("survey");
    pending["feedbackUserId"] = json!("u1");
    f.event("feedback", "pending", time, pending).await?;
    let mut older_source = feedback(json!(100.0));
    older_source["reviewStatus"] = json!("reviewed");
    older_source["source"] = json!("manual");
    older_source["feedbackUserId"] = json!("u1");
    f.event("feedback", "legacy-source", time, older_source)
        .await?;
    let mut other_user = feedback(json!(100.0));
    other_user["reviewStatus"] = json!("reviewed");
    other_user["feedbackSource"] = json!("survey");
    other_user["feedbackUserId"] = json!("u2");
    f.event("feedback", "other-user", time, other_user).await?;
    f.event("feedback", "labeled", time, feedback(json!("great")))
        .await?;

    let result = breakdown(
        &router,
        json!({
            "feedbackType":"rating",
            "feedbackSource":"survey",
            "groupBy":["feedbackUserId"],
            "aggregation":"sum",
            "filters":{"reviewStatus":"reviewed","feedbackUserId":"u1"}
        }),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(
        group(&result, 0)["dimensions"]["feedbackUserId"],
        json!("u1")
    );
    assert_eq!(group(&result, 0)["value"], json!(5));
    Ok(())
}

#[tokio::test]
async fn feedback_source_identity_coalesces_older_source_and_filter_falls_back() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T12:00:00Z";
    let direct = json!({"feedbackType":"rating", "feedbackSource":"survey", "source":"survey", "value":3.0, "tags":["release","review"], "metadata":{"k":"v"}});
    f.event("feedback", "direct", time, direct).await?;
    let older_data = json!({"feedbackType":"rating", "source":"survey", "value":7.0, "tags":["release","review"], "metadata":{"k":"v"}});
    f.event("feedback", "legacy", time, older_data).await?;

    let result = breakdown(
        &router,
        json!({"feedbackType":"rating","feedbackSource":"survey","groupBy":["feedbackSource"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(
        group(&result, 0)["dimensions"]["feedbackSource"],
        json!("survey")
    );
    assert_eq!(group(&result, 0)["value"], json!(10));

    let fallback = breakdown(
        &router,
        json!({"feedbackType":"rating","groupBy":["feedbackSource"],"aggregation":"sum","filters":{"source":"survey"}}),
    )
    .await?;
    assert_eq!(group(&fallback, 0)["value"], json!(10));
    Ok(())
}

#[tokio::test]
async fn invalid_group_by_key_reports_pinned_500_message() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "feedback",
        "one",
        "2026-02-10T10:00:00Z",
        feedback(json!(2.5)),
    )
    .await?;
    let (status, result) = send(
        &router,
        Body::from(
            json!({"feedbackType":"rating","groupBy":["nope"],"aggregation":"sum"}).to_string(),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(result["error"], "Invalid groupBy column(s): nope");
    for key in ["tags", "metadata", "scope", "labels", "value"] {
        let (status, result) = send(
            &router,
            Body::from(
                json!({"feedbackType":"rating","groupBy":[key],"aggregation":"sum"}).to_string(),
            ),
        )
        .await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{key}");
        assert_eq!(result["error"], format!("Invalid groupBy column(s): {key}"));
    }
    Ok(())
}

#[tokio::test]
async fn zod_issues_follow_schema_shape_order_and_typed_messages() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let cases: [(Value, Vec<(&str, &str)>); 8] = [
        (
            json!({"groupBy":[],"aggregation":"sum"}),
            vec![
                (
                    "feedbackType",
                    "Invalid input: expected string, received undefined",
                ),
                ("groupBy", "Too small: expected array to have >=1 items"),
            ],
        ),
        (
            json!({"feedbackType":5,"groupBy":"environment","aggregation":"sum"}),
            vec![
                (
                    "feedbackType",
                    "Invalid input: expected string, received number",
                ),
                ("groupBy", "Invalid input: expected array, received string"),
            ],
        ),
        (
            json!({"feedbackType":"rating","groupBy":["environment",7],"aggregation":"sum"}),
            vec![(
                "groupBy.1",
                "Invalid input: expected string, received number",
            )],
        ),
        (
            json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"median"}),
            vec![("aggregation", AGGREGATION_ISSUE)],
        ),
        (
            json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"sum","filters":{"traceId":9}}),
            vec![(
                "filters.traceId",
                "Invalid input: expected string, received number",
            )],
        ),
        (
            json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"sum","filters":{"reviewStatus":"unreviewed"}}),
            vec![("filters.reviewStatus", REVIEW_STATUS_ISSUE)],
        ),
        (
            json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"sum","filters":{"feedbackType":[5]}}),
            vec![("filters.feedbackType", "Invalid input")],
        ),
        (
            json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"sum","filters":[1]}),
            vec![("filters", "Invalid input: expected object, received array")],
        ),
    ];
    for (body, expected) in cases {
        let (status, result) = send(&router, Body::from(body.to_string())).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {result}");
        assert_eq!(result["error"], "Invalid request body");
        let issues = result["issues"].as_array().expect("issues array");
        assert_eq!(issues.len(), expected.len(), "{body} -> {result}");
        for (issue, (field, message)) in issues.iter().zip(expected) {
            assert_eq!(issue["field"], json!(field), "{body}");
            assert_eq!(issue["message"], json!(message), "{body}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn disabled_store_reports_validation_400_before_domain_501() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(false);
    f.event(
        "feedback",
        "one",
        "2026-02-10T10:00:00Z",
        feedback(json!(2.5)),
    )
    .await?;
    let (status, result) = send(
        &router,
        Body::from(
            json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"sum"})
                .to_string(),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        result["error"],
        "Observability storage domain is not available"
    );
    let (status, result) = send(
        &router,
        Body::from(json!({"feedbackType":"rating","groupBy":[],"aggregation":"sum"}).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(result["error"], "Invalid request body");
    Ok(())
}

#[tokio::test]
async fn last_and_count_aggregate_per_group_and_timestamp_groups_render_dates() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let mut older = feedback(json!(1.0));
    older["environment"] = json!("prod");
    f.event("feedback", "old", "2026-02-10T10:00:00Z", older)
        .await?;
    let mut newer = feedback(json!(5.0));
    newer["environment"] = json!("prod");
    f.event("feedback", "new", "2026-02-10T11:00:00Z", newer)
        .await?;
    let mut dev = feedback(json!(2.0));
    dev["environment"] = json!("dev");
    f.event("feedback", "dev-1", "2026-02-10T09:00:00Z", dev)
        .await?;

    let last = breakdown(
        &router,
        json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"last"}),
    )
    .await?;
    assert_eq!(group(&last, 0)["dimensions"]["environment"], json!("prod"));
    assert_eq!(group(&last, 0)["value"], json!(5));
    assert_eq!(group(&last, 1)["dimensions"]["environment"], json!("dev"));
    assert_eq!(group(&last, 1)["value"], json!(2));

    let count = breakdown(
        &router,
        json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"count"}),
    )
    .await?;
    assert_eq!(group(&count, 0)["dimensions"]["environment"], json!("prod"));
    assert_eq!(group(&count, 0)["value"], json!(2));
    assert_eq!(group(&count, 1)["dimensions"]["environment"], json!("dev"));
    assert_eq!(group(&count, 1)["value"], json!(1));

    let timestamped = breakdown(
        &router,
        json!({"feedbackType":"rating","groupBy":["timestamp"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(timestamped["groups"].as_array().map(|a| a.len()), Some(3));
    assert_eq!(group(&timestamped, 0)["value"], json!(5));
    for index in 0..3 {
        let rendered = group(&timestamped, index)["dimensions"]["timestamp"]
            .as_str()
            .unwrap_or_default();
        assert!(rendered.contains("Feb 10 2026"), "{index}: {rendered}");
    }
    Ok(())
}

#[tokio::test]
async fn feedback_type_filter_array_intersects_identity_and_empty_is_skipped() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T12:00:00Z";
    let mut rated = feedback(json!(4.0));
    rated["feedbackUserId"] = json!("u1");
    f.event("feedback", "rated", time, rated).await?;
    let mut other = feedback(json!(100.0));
    other["feedbackType"] = json!("thumbs");
    other["feedbackUserId"] = json!("u1");
    f.event("feedback", "other", time, other).await?;

    let result = breakdown(
        &router,
        json!({
            "feedbackType":"rating",
            "groupBy":["feedbackType"],
            "aggregation":"sum",
            "filters":{"feedbackType":["thumbs","rating"],"feedbackUserId":"u1"}
        }),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(
        group(&result, 0)["dimensions"]["feedbackType"],
        json!("rating")
    );
    assert_eq!(group(&result, 0)["value"], json!(4));

    let empty_filter = breakdown(
        &router,
        json!({
            "feedbackType":"rating",
            "groupBy":["feedbackType"],
            "aggregation":"sum",
            "filters":{"feedbackType":[]}
        }),
    )
    .await?;
    assert_eq!(group(&empty_filter, 0)["value"], json!(4));
    Ok(())
}

#[tokio::test]
async fn imported_subnormal_feedback_preserves_zero_group_and_count() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let payload = feedback(json!(0));
    for (id, measure) in [
        ("zero", "0"),
        ("tiny-positive", "1e-500"),
        ("tiny-negative", "-1e-500"),
        ("ordinary", "2.5"),
    ] {
        sqlx::query(
            "INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) \
             VALUES ('feedback',$1,'2026-02-10T12:00:00Z',jsonb_set($2::jsonb, '{value}', $3::text::jsonb),$4)",
        )
        .bind(id)
        .bind(&payload)
        .bind(measure)
        .bind(crate::units::observability_store::FIXTURE_PROJECT)
        .execute(&f.pool)
        .await?;
    }
    let counts = breakdown(
        &router,
        json!({"feedbackType":"rating","groupBy":["valueNumber"],"aggregation":"count"}),
    )
    .await?;
    let groups = counts["groups"].as_array().ok_or("missing groups")?;
    assert_eq!(groups.len(), 2);
    assert!(
        groups
            .iter()
            .any(|group| { group["dimensions"]["valueNumber"] == "0" && group["value"] == 3 })
    );
    assert!(
        groups
            .iter()
            .any(|group| { group["dimensions"]["valueNumber"] == "2.5" && group["value"] == 1 })
    );
    let sums = breakdown(
        &router,
        json!({"feedbackType":"rating","groupBy":["feedbackType"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(group(&sums, 0)["value"], json!(2.5));
    Ok(())
}
