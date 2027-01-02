use super::*;
use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, Request},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const BLOCKED_FEEDBACK_LOCK_QUERY: &str = "SELECT payload FROM scarlett_observability_events%";

struct Fixture {
    pool: sqlx::PgPool,
    router: Router,
    _db: ReplayDb,
}

fn scope() -> ObservabilityScope {
    ObservabilityScope::new(
        &super::super::contract::ProjectScope::new(
            "local",
            crate::units::observability_store::FIXTURE_PROJECT,
        ),
        "local",
    )
}

async fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::units::observability_store::install_for_test(&pool).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let router = crate::units::test_app(storage).layer(Extension(
        crate::units::observability_store::LocalObservabilityForTest,
    ));
    Ok(Fixture {
        pool,
        router,
        _db: db,
    })
}

async fn mounted_request(
    router: &Router,
    method: Method,
    uri: &str,
    body: &[u8],
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri)
        .header("origin", "http://localhost:4111")
        .header("host", "localhost:4111")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header("content-type", "application/json")
        .body(Body::from(body.to_vec()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

fn local_payload(id: &str, review_status: &str) -> Value {
    json!({
        "id": id,
        "organizationId": "local",
        "userId": "local",
        "reviewStatus": review_status,
        "comment": "keep-me",
        "tags": ["alpha"],
        "traceId": "t-1",
        "timestamp": "2026-01-01T00:00:00Z",
    })
}

async fn seed_feedback(pool: &sqlx::PgPool, id: &str, payload: &Value) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind,id,payload,\"timestamp\",project_id)
         VALUES ('feedback',$1,$2,'2026-01-01T00:00:00Z',$3)",
    )
    .bind(id)
    .bind(payload)
    .bind(crate::units::observability_store::FIXTURE_PROJECT)
    .execute(pool)
    .await?;
    Ok(())
}

async fn patch(
    pool: &sqlx::PgPool,
    id: &str,
    body: &[u8],
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let result = timeout(
        REQUEST_TIMEOUT,
        super::handle_scoped(pool, &scope(), id, body),
    )
    .await
    .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
    result.map_err(|error| -> Box<dyn std::error::Error> { error.into() })
}

async fn detail_payload(
    pool: &sqlx::PgPool,
    id: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let path = format!("/api/observability/feedback/{id}");
    let (status, body) = timeout(
        REQUEST_TIMEOUT,
        super::super::observability_events::read_scoped(pool, &scope(), &path, ""),
    )
    .await
    .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?
    .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
    assert_eq!(status, StatusCode::OK);
    Ok(body["feedback"].clone())
}

async fn stored_review_status(
    pool: &sqlx::PgPool,
    id: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT payload->>'reviewStatus' FROM scarlett_observability_events WHERE kind='feedback' AND id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

async fn outbox_count(pool: &sqlx::PgPool, id: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM scarlett_signal_changes WHERE kind='feedback' AND id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

async fn wait_for_blocked_feedback_patches(
    pool: &sqlx::PgPool,
    blocker_pid: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut ticks = tokio::time::interval(Duration::from_millis(20));
    for _ in 0..100 {
        ticks.tick().await;
        let blocked: i64 = sqlx::query_scalar(
            "WITH RECURSIVE blocked(pid) AS (
                 SELECT $1::int
                 UNION
                 SELECT a.pid FROM pg_stat_activity a JOIN blocked b
                   ON b.pid = ANY(pg_blocking_pids(a.pid))
                 WHERE a.datname = current_database() AND a.state = 'active'
                   AND a.query LIKE $2
             ) SELECT count(*) FROM blocked WHERE pid <> $1",
        )
        .bind(blocker_pid)
        .bind(BLOCKED_FEEDBACK_LOCK_QUERY)
        .fetch_one(pool)
        .await?;
        if blocked >= 2 {
            return Ok(());
        }
    }
    Err("both feedback PATCH requests did not block on the locked row".into())
}

#[tokio::test]
async fn success_returns_updated_record_directly_and_preserves_unchanged_fields()
-> Result<(), Box<dyn std::error::Error>> {
    let fx = fixture().await?;
    seed_feedback(&fx.pool, "fb-ok", &local_payload("fb-ok", "needs-review")).await?;
    let (status, body) = patch(&fx.pool, "fb-ok", br#"{"reviewStatus":"reviewed"}"#).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["reviewStatus"], json!("reviewed"));
    assert_eq!(body["comment"], json!("keep-me"));
    assert_eq!(body["tags"], json!(["alpha"]));
    assert_eq!(body["traceId"], json!("t-1"));
    assert_eq!(body["id"], json!("fb-ok"));
    let reloaded = detail_payload(&fx.pool, "fb-ok").await?;
    assert_eq!(reloaded["reviewStatus"], json!("reviewed"));
    assert_eq!(reloaded["comment"], json!("keep-me"));
    assert_eq!(reloaded["tags"], json!(["alpha"]));
    assert_eq!(reloaded["timestamp"], json!("2026-01-01T00:00:00.000Z"));
    Ok(())
}

#[tokio::test]
async fn real_update_drives_existing_outbox_trigger_with_exactly_one_new_marker()
-> Result<(), Box<dyn std::error::Error>> {
    let fx = fixture().await?;
    seed_feedback(
        &fx.pool,
        "fb-delta",
        &local_payload("fb-delta", "needs-review"),
    )
    .await?;
    assert_eq!(outbox_count(&fx.pool, "fb-delta").await?, 1);
    let mut blocker = fx.pool.begin().await?;
    sqlx::query(
        "SELECT id FROM scarlett_observability_events WHERE kind='feedback' AND id=$1 FOR UPDATE",
    )
    .bind("fb-delta")
    .fetch_one(&mut *blocker)
    .await?;
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await?;
    let first = patch(&fx.pool, "fb-delta", br#"{"reviewStatus":"reviewed"}"#);
    let second = patch(&fx.pool, "fb-delta", br#"{"reviewStatus":"reviewed"}"#);
    tokio::pin!(first);
    tokio::pin!(second);
    let blocked = wait_for_blocked_feedback_patches(&fx.pool, blocker_pid);
    tokio::pin!(blocked);
    tokio::select! {
        result = &mut first => return Err(format!("first PATCH finished before both requests blocked: {result:?}").into()),
        result = &mut second => return Err(format!("second PATCH finished before both requests blocked: {result:?}").into()),
        result = &mut blocked => result?,
    }
    blocker.commit().await?;
    let (first, second) = tokio::join!(first, second);
    for result in [first, second] {
        let (status, body) = result?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["reviewStatus"], json!("reviewed"));
        assert_eq!(body["comment"], json!("keep-me"));
    }
    assert_eq!(outbox_count(&fx.pool, "fb-delta").await?, 2);
    let (delta_status, delta) = timeout(
        REQUEST_TIMEOUT,
        super::super::observability_signal_delta::read_delta_scoped(
            &fx.pool,
            &scope(),
            "/api/observability/feedback",
            "mode=delta&after=0:0",
        ),
    )
    .await
    .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?
    .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
    assert_eq!(delta_status, StatusCode::OK);
    let items = delta["feedback"]
        .as_array()
        .ok_or("missing feedback delta items")?;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["reviewStatus"], json!("reviewed"));
    assert_eq!(items[0]["comment"], json!("keep-me"));
    let held_cursor = delta["deltaCursor"]
        .as_str()
        .ok_or("missing delta cursor after real status change")?
        .to_owned();
    let (first, second) = tokio::join!(
        patch(&fx.pool, "fb-delta", br#"{"reviewStatus":"reviewed"}"#),
        patch(&fx.pool, "fb-delta", br#"{"reviewStatus":"reviewed"}"#),
    );
    for result in [first, second] {
        let (repeat_status, repeated) = result?;
        assert_eq!(repeat_status, StatusCode::OK);
        assert_eq!(repeated["reviewStatus"], json!("reviewed"));
        assert_eq!(repeated["comment"], json!("keep-me"));
    }
    assert_eq!(outbox_count(&fx.pool, "fb-delta").await?, 2);
    let (replay_status, replay) = timeout(
        REQUEST_TIMEOUT,
        super::super::observability_signal_delta::read_delta_scoped(
            &fx.pool,
            &scope(),
            "/api/observability/feedback",
            &format!("mode=delta&after={held_cursor}"),
        ),
    )
    .await
    .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?
    .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
    assert_eq!(replay_status, StatusCode::OK);
    assert_eq!(replay["feedback"], json!([]));
    Ok(())
}

#[tokio::test]
async fn older_feedback_gets_project_canonical_timestamp_and_review_status_without_mutation()
-> Result<(), Box<dyn std::error::Error>> {
    let fx = fixture().await?;
    for (id, review_status, timestamp) in [
        ("fb-missing-status", None, "2026-02-03T04:05:06.789Z"),
        (
            "fb-null-status",
            Some(Value::Null),
            "2026-02-03T05:05:06.120+01:00",
        ),
        (
            "fb-invalid-status",
            Some(json!("pending")),
            "2026-02-04T04:05:06Z",
        ),
        (
            "fb-reviewed",
            Some(json!("reviewed")),
            "2026-02-05T04:05:06.456789Z",
        ),
    ] {
        let mut payload = json!({
            "id": id,
            "organizationId": "local",
            "userId": "local",
            "timestamp": "1999-01-01T00:00:00Z",
            "comment": "preserve",
        });
        if let Some(review_status) = review_status {
            payload["reviewStatus"] = review_status;
        }
        let persisted_timestamp =
            chrono::DateTime::parse_from_rfc3339(timestamp)?.with_timezone(&chrono::Utc);
        sqlx::query(
            "INSERT INTO scarlett_observability_events(kind,id,payload,\"timestamp\",project_id) VALUES ('feedback',$1,$2,$3,$4)",
        )
        .bind(id)
        .bind(payload)
        .bind(persisted_timestamp)
        .bind(crate::units::observability_store::FIXTURE_PROJECT)
        .execute(&fx.pool)
        .await?;
    }

    let (status, list) = mounted_request(
        &fx.router,
        Method::GET,
        "/api/observability/feedback?organizationId=local&userId=local&direction=ASC",
        b"",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let items = list["feedback"].as_array().ok_or("missing feedback list")?;
    assert_eq!(items.len(), 4);
    for (id, expected_status, expected_timestamp) in [
        (
            "fb-missing-status",
            "needs-review",
            "2026-02-03T04:05:06.789Z",
        ),
        ("fb-null-status", "needs-review", "2026-02-03T04:05:06.120Z"),
        (
            "fb-invalid-status",
            "needs-review",
            "2026-02-04T04:05:06.000Z",
        ),
        ("fb-reviewed", "reviewed", "2026-02-05T04:05:06.456Z"),
    ] {
        let listed = items
            .iter()
            .find(|item| item["id"] == json!(id))
            .ok_or("missing listed feedback")?;
        assert_eq!(listed["timestamp"], json!(expected_timestamp));
        assert_eq!(listed["reviewStatus"], json!(expected_status));
        assert_eq!(listed["comment"], json!("preserve"));

        let (detail_status, detail) = mounted_request(
            &fx.router,
            Method::GET,
            &format!("/api/observability/feedback/{id}"),
            b"",
        )
        .await?;
        assert_eq!(detail_status, StatusCode::OK);
        assert_eq!(detail["feedback"], *listed);
    }

    let persisted: Value = sqlx::query_scalar(
        "SELECT jsonb_object_agg(id, payload) FROM scarlett_observability_events WHERE kind='feedback'",
    )
    .fetch_one(&fx.pool)
    .await?;
    for id in [
        "fb-missing-status",
        "fb-null-status",
        "fb-invalid-status",
        "fb-reviewed",
    ] {
        assert_eq!(persisted[id]["timestamp"], json!("1999-01-01T00:00:00Z"));
        assert_eq!(persisted[id]["comment"], json!("preserve"));
    }
    assert!(persisted["fb-missing-status"]["reviewStatus"].is_null());
    assert_eq!(persisted["fb-null-status"]["reviewStatus"], Value::Null);
    assert_eq!(
        persisted["fb-invalid-status"]["reviewStatus"],
        json!("pending")
    );
    assert_eq!(persisted["fb-reviewed"]["reviewStatus"], json!("reviewed"));
    Ok(())
}

#[tokio::test]
async fn mounted_review_mutation_changes_the_scoped_feedback_consumer_query()
-> Result<(), Box<dyn std::error::Error>> {
    let fx = fixture().await?;
    seed_feedback(
        &fx.pool,
        "fb-target",
        &local_payload("fb-target", "needs-review"),
    )
    .await?;
    seed_feedback(
        &fx.pool,
        "fb-prior-review",
        &local_payload("fb-prior-review", "reviewed"),
    )
    .await?;
    seed_feedback(
        &fx.pool,
        "fb-foreign-review",
        &json!({
            "id": "fb-foreign-review",
            "organizationId": "other-org",
            "userId": "other-user",
            "reviewStatus": "reviewed",
        }),
    )
    .await?;

    let query =
        "/api/observability/feedback?reviewStatus=reviewed&organizationId=local&userId=local";
    let (status, body) = mounted_request(&fx.router, Method::GET, query, b"").await?;
    assert_eq!(status, StatusCode::OK);
    let mut ids = body["feedback"]
        .as_array()
        .ok_or("missing feedback collection")?
        .iter()
        .filter_map(|feedback| feedback["id"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    ids.sort();
    assert_eq!(ids, vec!["fb-prior-review"]);

    let (status, body) = mounted_request(
        &fx.router,
        Method::PATCH,
        "/api/observability/feedback/fb-target/review-status",
        br#"{"reviewStatus":"reviewed"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["reviewStatus"], json!("reviewed"));

    let (status, body) = mounted_request(&fx.router, Method::GET, query, b"").await?;
    assert_eq!(status, StatusCode::OK);
    let mut ids = body["feedback"]
        .as_array()
        .ok_or("missing feedback collection")?
        .iter()
        .filter_map(|feedback| feedback["id"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    ids.sort();
    assert_eq!(ids, vec!["fb-prior-review", "fb-target"]);

    let (status, body) = mounted_request(
        &fx.router,
        Method::GET,
        "/api/observability/feedback?reviewStatus=needs-review&organizationId=local&userId=local",
        b"",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["feedback"], json!([]));
    Ok(())
}

#[tokio::test]
async fn feedback_get_review_status_filter_uses_normalized_older_status()
-> Result<(), Box<dyn std::error::Error>> {
    let fx = fixture().await?;
    for (id, review_status) in [
        ("fb-legacy-no-status", None),
        ("fb-legacy-null", Some(Value::Null)),
        ("fb-legacy-invalid", Some(json!("queued"))),
        ("fb-legacy-reviewed", Some(json!("reviewed"))),
    ] {
        let mut payload = json!({
            "id": id,
            "organizationId": "local",
            "userId": "local",
            "timestamp": "1999-01-01T00:00:00Z",
        });
        if let Some(review_status) = review_status {
            payload["reviewStatus"] = review_status;
        }
        sqlx::query(
            "INSERT INTO scarlett_observability_events(kind,id,payload,\"timestamp\",project_id) VALUES ('feedback',$1,$2,'2026-03-01T00:00:00Z',$3)",
        )
        .bind(id)
        .bind(payload)
        .bind(crate::units::observability_store::FIXTURE_PROJECT)
        .execute(&fx.pool)
        .await?;
    }

    for (filter, expected_ids) in [
        (
            "needs-review",
            vec!["fb-legacy-no-status", "fb-legacy-null", "fb-legacy-invalid"],
        ),
        ("reviewed", vec!["fb-legacy-reviewed"]),
    ] {
        let query = format!(
            "/api/observability/feedback?reviewStatus={filter}&organizationId=local&userId=local"
        );
        let (status, body) = mounted_request(&fx.router, Method::GET, &query, b"").await?;
        assert_eq!(status, StatusCode::OK);
        let mut ids = body["feedback"]
            .as_array()
            .ok_or("missing filtered feedback list")?
            .iter()
            .filter_map(|item| item["id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        ids.sort();
        let mut expected = expected_ids
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        expected.sort();
        assert_eq!(ids, expected);
    }
    Ok(())
}

#[tokio::test]
async fn foreign_tenant_patch_is_denied_without_any_write() -> Result<(), Box<dyn std::error::Error>>
{
    let fx = fixture().await?;
    seed_feedback(
        &fx.pool,
        "fb-foreign",
        &json!({
            "id": "fb-foreign",
            "organizationId": "other-org",
            "userId": "other-user",
            "comment": "foreign-comment",
            "traceId": "t-f"
        }),
    )
    .await?;
    let (status, body) = patch(&fx.pool, "fb-foreign", br#"{"reviewStatus":"reviewed"}"#).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error": "Feedback not found"}));
    assert_eq!(stored_review_status(&fx.pool, "fb-foreign").await?, None);
    assert_eq!(outbox_count(&fx.pool, "fb-foreign").await?, 1);
    Ok(())
}

#[tokio::test]
async fn invalid_bodies_reject_with_pinned_contract() -> Result<(), Box<dyn std::error::Error>> {
    let fx = fixture().await?;
    seed_feedback(&fx.pool, "fb-val", &local_payload("fb-val", "needs-review")).await?;
    let enum_body = json!({"error": "Invalid request body", "issues": [{"field": "reviewStatus", "message": super::REVIEW_STATUS_ISSUE}]});
    for body in [
        br#"{}"#.as_slice(),
        br#"{"reviewStatus":"done"}"#,
        br#"{"reviewStatus":5}"#,
        br#"{"reviewStatus":null}"#,
    ] {
        let (status, got) = patch(&fx.pool, "fb-val", body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
        assert_eq!(got, enum_body);
    }
    // Empty and whitespace-only bodies reach the pinned zod fallback: the
    // server parses `{}`, fails on the missing status, and rethrows the
    // undefined-root issue.
    for body in [br#""#.as_slice(), b"   ", b"\t\n"] {
        let (status, got) = patch(&fx.pool, "fb-val", body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
        assert_eq!(got["issues"][0]["field"], json!("root"), "{body:?}");
        assert_eq!(
            got["issues"][0]["message"],
            json!("Invalid input: expected object, received undefined"),
            "{body:?}"
        );
    }
    // Malformed JSON reports the raw parse message under field `body`.
    let (status, got) = patch(&fx.pool, "fb-val", b"not-json").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(got["issues"][0]["field"], json!("body"));
    assert_eq!(
        got["issues"][0]["message"],
        json!("Unexpected token 'o', \"not-json\" is not valid JSON")
    );
    let root_cases: &[(&[u8], &str)] = &[
        (b"[1,2]", "array"),
        (b"null", "null"),
        (b"5", "number"),
        (b"\"str\"", "string"),
        (b"true", "boolean"),
    ];
    for (body, type_name) in root_cases {
        let (status, got) = patch(&fx.pool, "fb-val", body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(got["issues"][0]["field"], json!("root"));
        assert_eq!(
            got["issues"][0]["message"],
            json!(format!(
                "Invalid input: expected object, received {type_name}"
            ))
        );
    }
    let oversized = vec![b'x'; super::BODY_LIMIT + 1];
    let (status, got) = patch(&fx.pool, "fb-val", &oversized).await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(got, json!({"error": "Request body too large"}));
    let (status, body) = patch(
        &fx.pool,
        "fb-val",
        br#"{"reviewStatus":"reviewed","junk":true}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["reviewStatus"], json!("reviewed"));
    Ok(())
}

#[tokio::test]
async fn missing_feedback_is_404_without_writes() -> Result<(), Box<dyn std::error::Error>> {
    let fx = fixture().await?;
    seed_feedback(
        &fx.pool,
        "fb-present",
        &local_payload("fb-present", "needs-review"),
    )
    .await?;
    let (status, body) = patch(&fx.pool, "fb-absent", br#"{"reviewStatus":"reviewed"}"#).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error": "Feedback not found"}));
    assert_eq!(
        stored_review_status(&fx.pool, "fb-present").await?,
        Some("needs-review".to_owned())
    );
    assert_eq!(outbox_count(&fx.pool, "fb-present").await?, 1);
    assert_eq!(outbox_count(&fx.pool, "fb-absent").await?, 0);
    Ok(())
}

#[test]
fn review_status_parsing_is_exact() {
    assert_eq!(
        super::parse_review_status(br#"{"reviewStatus":"reviewed"}"#).ok(),
        Some("reviewed")
    );
    assert_eq!(
        super::parse_review_status(br#"{"reviewStatus":"needs-review"}"#).ok(),
        Some("needs-review")
    );
    assert!(super::parse_review_status(br#"{}"#).is_err());
    assert!(super::parse_review_status(br#"[]"#).is_err());
}
