use super::super::test_support::{registry, storage_at};
use super::*;
use axum::http::Method;
use std::time::Duration;
use tower::ServiceExt;

fn db_url() -> String {
    let port = std::env::var("REPLAY_PGPORT").unwrap_or_else(|_| "54339".to_owned());
    format!("postgres://factory@127.0.0.1:{port}/scarlett_rust_parity")
}

fn json_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, "application/json".parse().expect("header"));
    headers
}

#[test]
fn v8_json_error_messages_match_the_original() {
    let cases: &[(&str, &str)] = &[
        (
            "{not json",
            "Expected property name or '}' in JSON at position 1 (line 1 column 2)",
        ),
        (
            "{\"message\":\"x\"",
            "Expected ',' or '}' after property value in JSON at position 14 (line 1 column 15)",
        ),
        (
            "not json",
            "Unexpected token 'o', \"not json\" is not valid JSON",
        ),
        ("@", "Unexpected token '@', \"@\" is not valid JSON"),
        (
            "@12345678901234567890",
            "Unexpected token '@', \"@123456789\"... is not valid JSON",
        ),
        (
            "{",
            "Expected property name or '}' in JSON at position 1 (line 1 column 2)",
        ),
        (
            "{\"a\"",
            "Expected ':' after property name in JSON at position 4 (line 1 column 5)",
        ),
        ("[", "Unexpected end of JSON input"),
        (
            "[1",
            "Expected ',' or ']' after array element in JSON at position 2 (line 1 column 3)",
        ),
        (
            "{\n\"a\":1\n2}",
            "Expected ',' or '}' after property value in JSON at position 8 (line 3 column 1)",
        ),
        (
            "{\"a\":1}}",
            "Unexpected non-whitespace character after JSON at position 7 (line 1 column 8)",
        ),
        (
            "\"a\\q\"",
            "Bad escaped character in JSON at position 3 (line 1 column 4)",
        ),
    ];
    for (input, expected) in cases {
        let observed = json_parse_error(input).unwrap_or_else(|| panic!("v8 text for {input:?}"));
        assert_eq!(&observed, expected, "v8 message for {input:?}");
    }
}

#[test]
fn body_schema_issues_match_the_original() {
    type BodyCase<'a> = (&'a str, Result<&'a str, (&'a str, &'a str)>);
    let cases: Vec<BodyCase> = vec![
        ("{}", Ok("")),
        ("{\"title\":\"Synthetic created\"}", Ok("Synthetic created")),
        ("{\"title\":\"\"}", Ok("")),
        (
            "{\"title\":null}",
            Err(("title", "Invalid input: expected string, received null")),
        ),
        (
            "{\"title\":7}",
            Err(("title", "Invalid input: expected string, received number")),
        ),
        (
            "{\"title\":[\"a\"]}",
            Err(("title", "Invalid input: expected string, received array")),
        ),
        (
            "{\"title\":{}}",
            Err(("title", "Invalid input: expected string, received object")),
        ),
        (
            "[]",
            Err(("root", "Invalid input: expected object, received array")),
        ),
        (
            "\"synthetic\"",
            Err(("root", "Invalid input: expected object, received string")),
        ),
        (
            "3",
            Err(("root", "Invalid input: expected object, received number")),
        ),
        (
            "true",
            Err(("root", "Invalid input: expected object, received boolean")),
        ),
        (
            "null",
            Err(("root", "Invalid input: expected object, received null")),
        ),
    ];
    for (body, expected) in &cases {
        match super::parse(Some(body.as_bytes()), &json_headers()) {
            Ok(title) => {
                let expected_title = match expected {
                    Ok(expected) => (*expected).to_owned(),
                    Err((field, message)) => panic!(
                        "expected issue {field}: {message} for {body:?}, got title {title:?}"
                    ),
                };
                assert_eq!(title, expected_title, "title for {body:?}");
            }
            Err(response) => {
                assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body:?}");
                let observed: Value = parse_body(response).expect("json body");
                let issues = observed["issues"].as_array().expect("issues");
                assert_eq!(issues.len(), 1, "{body:?}");
                assert_eq!(observed["error"], "Invalid request body", "{body:?}");
                let (expected_field, expected_message) = match expected {
                    Ok(title) => panic!("expected title {title:?} for {body:?}"),
                    Err((field, message)) => ((*field).to_owned(), (*message).to_owned()),
                };
                assert_eq!(issues[0]["field"], expected_field, "{body:?}");
                assert_eq!(issues[0]["message"], expected_message, "{body:?}");
            }
        }
    }
}

fn parse_body(response: Response) -> Option<Value> {
    let bytes = tokio::runtime::Runtime::new()
        .ok()?
        .block_on(axum::body::to_bytes(response.into_body(), usize::MAX))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && [8, 13, 18, 23].iter().all(|index| bytes[*index] == b'-')
        && bytes[14] == b'4'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 8 | 13 | 18 | 23) || byte.is_ascii_hexdigit())
}

fn is_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() == 24 || bytes.len() == 20)
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[bytes.len() - 1] == b'Z'
        && bytes[..4].iter().all(|byte| byte.is_ascii_digit())
        && bytes[5..7].iter().all(|byte| byte.is_ascii_digit())
        && bytes[8..10].iter().all(|byte| byte.is_ascii_digit())
        && bytes[11..13].iter().all(|byte| byte.is_ascii_digit())
        && bytes[13] == b':'
        && bytes[14..16].iter().all(|byte| byte.is_ascii_digit())
        && bytes[16] == b':'
        && bytes[17..19].iter().all(|byte| byte.is_ascii_digit())
}

fn normalize(value: &Value) -> Value {
    match value {
        Value::String(text) if is_uuid(text) => Value::String("<uuid>".to_owned()),
        Value::String(text) if is_timestamp(text) => Value::String("<t>".to_owned()),
        Value::Array(items) => Value::Array(items.iter().map(normalize).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), normalize(item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn storage() -> ProjectReads {
    storage_at(&db_url())
}

const ROWS_SQL: &str = r#"
SELECT COALESCE(json_agg(json_build_object(
  'id', CASE WHEN id ~ '^[0-9a-f]{8}-' THEN '<uuid>' ELSE id END,
  'resourceId', "resourceId", 'title', title)
  ORDER BY "resourceId", title, id), '[]'::json)
FROM scarlett_threads WHERE id LIKE 'thread-create-glm-%'
   OR "resourceId" IN ('local','foreign-synthetic','peer-user','thread-create-glm-self')
"#;

fn pin() -> Value {
    serde_json::from_slice(include_bytes!(
        "../../../../rust/parity/rust-controller-thread-create-glm-original.json"
    ))
    .expect("valid capture receipts")
}

fn pinned_case<'a>(pin: &'a Value, name: &str) -> &'a Value {
    pin["requests"]
        .as_array()
        .expect("requests")
        .iter()
        .find(|request| request["name"] == name)
        .unwrap_or_else(|| panic!("pinned case {name}"))
}

fn row_key(row: &Value) -> (String, String, String) {
    (
        row["resourceId"].as_str().unwrap_or_default().to_owned(),
        row["title"].as_str().unwrap_or_default().to_owned(),
        row["id"].as_str().unwrap_or_default().to_owned(),
    )
}

fn pinned_rows(pin: &Value) -> Vec<Value> {
    let mut rows: Vec<Value> = pin["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .map(|row| {
            let id = row["id"].as_str().unwrap_or_default();
            json!({
                "id": if is_uuid(id) { "<uuid>" } else { id },
                "resourceId": row["resourceId"].as_str().unwrap_or_default(),
                "title": row["title"].as_str().unwrap_or_default(),
            })
        })
        .collect();
    rows.sort_by_key(row_key);
    rows
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL oracle and its exact receipts"]
async fn replay_captured_thread_create_receipts() {
    super::super::test_support::isolate_controller_fixture(
        "factory-controller-thread-create-glm-fixtures.sql",
    )
    .await;
    let registry = registry();
    let storage = storage();
    let setup: Value = serde_json::from_str(
        r#"{"sessionId":"thread-create-glm-host","resourceId":"local","threadId":"thread-create-glm-first","tags":{"team":"synthetic"}}"#,
    )
    .expect("setup body");
    let seeded = super::super::lifecycle::handle(
        &registry,
        &storage,
        "code",
        Some(&setup),
        false,
        &json_headers(),
    )
    .await;
    assert_eq!(seeded.status(), StatusCode::OK, "seed host session");
    let pin = pin();
    let cases: &[(&str, &str, &str, &str)] = &[
        ("create_empty_body", "code", "thread-create-glm-host", "{}"),
        (
            "create_untitled",
            "code",
            "thread-create-glm-host",
            "{\"title\":\"\"}",
        ),
        (
            "create_titled",
            "code",
            "thread-create-glm-host",
            "{\"title\":\"Synthetic created\"}",
        ),
        (
            "create_unknown_fields",
            "code",
            "thread-create-glm-host",
            "{\"title\":\"Keep unknown\",\"resourceId\":\"foreign-synthetic\",\"threadId\":\"thread-create-glm-first\",\"tags\":{\"team\":\"other\"}}",
        ),
        (
            "create_title_null",
            "code",
            "thread-create-glm-host",
            "{\"title\":null}",
        ),
        (
            "create_title_number",
            "code",
            "thread-create-glm-host",
            "{\"title\":7}",
        ),
        (
            "create_title_array",
            "code",
            "thread-create-glm-host",
            "{\"title\":[\"a\"]}",
        ),
        (
            "create_title_object",
            "code",
            "thread-create-glm-host",
            "{\"title\":{}}",
        ),
        ("create_body_array", "code", "thread-create-glm-host", "[]"),
        (
            "create_body_string",
            "code",
            "thread-create-glm-host",
            "\"synthetic\"",
        ),
        ("create_body_null", "code", "thread-create-glm-host", "null"),
        ("create_body_number", "code", "thread-create-glm-host", "3"),
        (
            "create_body_boolean",
            "code",
            "thread-create-glm-host",
            "true",
        ),
        (
            "create_missing_session",
            "code",
            "thread-create-glm-missing",
            "{\"title\":\"Absent\"}",
        ),
        (
            "create_foreign_thread",
            "code",
            "thread-create-glm-foreign",
            "{\"title\":\"Foreign\"}",
        ),
        (
            "create_self_resource",
            "code",
            "thread-create-glm-self",
            "{\"title\":\"Self\"}",
        ),
        (
            "create_unknown_controller",
            "unknown",
            "thread-create-glm-host",
            "{\"title\":\"Unknown\"}",
        ),
        (
            "create_unknown_controller_twice",
            "unknown",
            "thread-create-glm-host",
            "{\"title\":\"Unknown again\"}",
        ),
        (
            "create_encoded_controller",
            "%63ode",
            "thread-create-glm-host",
            "{\"title\":\"Encoded\"}",
        ),
        (
            "create_encoded_session",
            "code",
            "thread-create-glm%2Dhost",
            "{\"title\":\"Encoded session\"}",
        ),
        (
            "create_absent_invalid_body",
            "code",
            "thread-create-glm-missing",
            "{\"title\":null}",
        ),
        (
            "create_absent_bad_root",
            "code",
            "thread-create-glm-missing",
            "[]",
        ),
        (
            "create_foreign_invalid_body",
            "code",
            "thread-create-glm-foreign",
            "{\"title\":1}",
        ),
        (
            "create_unknown_invalid_body",
            "unknown",
            "thread-create-glm-host",
            "{\"title\":1}",
        ),
        (
            "create_unknown_bad_root",
            "unknown",
            "thread-create-glm-host",
            "1",
        ),
        (
            "create_self_invalid_body",
            "code",
            "thread-create-glm-self",
            "{\"title\":1}",
        ),
        (
            "create_malformed_json",
            "code",
            "thread-create-glm-host",
            "{not json",
        ),
        (
            "create_resource_alias",
            "code",
            "local",
            "{\"title\":\"Alias\"}",
        ),
        (
            "create_peer_private",
            "code",
            "thread-create-glm-peer",
            "{\"title\":\"Peer\"}",
        ),
        (
            "create_after_model",
            "code",
            "thread-create-glm-host",
            "{\"title\":\"After model\"}",
        ),
        (
            "create_final",
            "code",
            "thread-create-glm-host",
            "{\"title\":\"Final\"}",
        ),
    ];
    for (name, controller, session, body) in cases {
        let expected = pinned_case(&pin, name);
        let response = super::handle(
            &registry,
            &storage,
            controller,
            session,
            Some(body.as_bytes()),
            &json_headers(),
        )
        .await;
        assert_eq!(
            u64::from(response.status().as_u16()),
            expected["status"].as_u64().expect("status"),
            "{name}"
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body");
        let observed: Value = serde_json::from_slice(&bytes).expect("json response body");
        assert_eq!(normalize(&observed), normalize(&expected["body"]), "{name}");
    }
    let observed_rows: Value = sqlx::query_scalar(ROWS_SQL)
        .fetch_one(&storage.pool)
        .await
        .expect("rows");
    assert_eq!(
        observed_rows,
        Value::Array(pinned_rows(&pin)),
        "stored rows"
    );
    println!(
        "Matched {} captured controller thread-create receipts",
        cases.len()
    );
}

#[tokio::test]
async fn oversized_thread_create_is_rejected_before_handler_mutates_storage() {
    let db = replay_db_rs::ReplayDb::start(
        replay_db_rs::ToolPaths::from_path().expect("locate replay-db tools"),
    )
        .await
        .expect("start isolated PostgreSQL oracle");
    let storage = storage_at(&db.url());
    let mut connection = storage.pool.acquire().await.expect("acquire database connection");
    crate::fresh_schema::ensure_public_schema(&mut *connection)
        .await
        .expect("create public schema");
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), stopped);
    let router = crate::units::router(
        storage.clone(),
        std::sync::Arc::default(),
        std::sync::Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    let session_id = "oversized-thread-create-session";
    let start = axum::http::Request::builder()
        .method(Method::POST)
        .uri("/api/agent-controller/code/sessions")
        .header(axum::http::header::HOST, "localhost")
        .header(CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(format!(
            r#"{{"sessionId":"{session_id}","resourceId":"local","threadId":"oversized-thread-create-original"}}"#
        )))
        .expect("build session start request");
    let started = router
        .clone()
        .oneshot(start)
        .await
        .expect("send session start request");
    assert_eq!(started.status(), StatusCode::OK, "start session");
    let count_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_threads WHERE metadata->>'factorySessionId' = $1",
    )
    .bind(session_id)
    .fetch_one(&storage.pool)
    .await
    .expect("count session threads before oversized request");
    let oversized = axum::http::Request::builder()
        .method(Method::POST)
        .uri(format!("/api/agent-controller/code/sessions/{session_id}/threads"))
        .header(axum::http::header::HOST, "localhost")
        .header(CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(vec![b' '; 4_718_593]))
        .expect("build oversized thread request");
    let rejected = router
        .clone()
        .oneshot(oversized)
        .await
        .expect("send oversized thread request");
    assert_eq!(rejected.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let rejected_bytes = axum::body::to_bytes(rejected.into_body(), 1024)
        .await
        .expect("read oversized-body rejection");
    let rejected_body: Value = serde_json::from_slice(&rejected_bytes)
        .expect("parse oversized-body rejection");
    assert_eq!(rejected_body, json!({"error":"Request body too large"}));
    let count_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_threads WHERE metadata->>'factorySessionId' = $1",
    )
    .bind(session_id)
    .fetch_one(&storage.pool)
    .await
    .expect("count session threads after oversized request");
    assert_eq!(count_after, count_before, "oversized body must not create a thread");
    drop(stop);
}

#[tokio::test]
async fn thread_create_waiting_on_deleted_project_is_refused() {
    let db = replay_db_rs::ReplayDb::start(
        replay_db_rs::ToolPaths::from_path().expect("locate replay-db tools"),
    )
    .await
    .expect("start isolated PostgreSQL oracle");
    let registry = registry();
    let storage = storage_at(&db.url());
    let mut connection = storage.pool.acquire().await.expect("acquire database connection");
    crate::fresh_schema::ensure_public_schema(&mut *connection)
        .await
        .expect("create public schema");
    let project_id = "c7100000-0000-4000-8000-000000000002";
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'Thread create lock project', now(), now())",
    )
    .bind(project_id)
    .execute(&storage.pool)
    .await
    .expect("seed project");
    let session_id = project_id;
    let setup = json!({
        "sessionId": session_id,
        "resourceId": project_id,
        "threadId": "thread-create-deleted-project-original"
    });
    let started = super::super::lifecycle::handle(
        &registry,
        &storage,
        "code",
        Some(&setup),
        false,
        &json_headers(),
    )
    .await;
    let status = started.status();
    let body = axum::body::to_bytes(started.into_body(), 1024)
        .await
        .expect("read project session start response");
    assert_eq!(
        status,
        StatusCode::OK,
        "start project session: {}",
        String::from_utf8_lossy(&body)
    );
    let rows_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_threads WHERE metadata->>'factorySessionId' = $1",
    )
    .bind(session_id)
    .fetch_one(&storage.pool)
    .await
    .expect("count existing session thread");
    let thread_before = registry
        .thread_for(session_id)
        .await
        .expect("session thread binding exists");

    let mut deletion = storage.pool.begin().await.expect("begin project deletion");
    sqlx::query("SELECT id FROM factory_projects WHERE id = $1::uuid FOR UPDATE")
        .bind(project_id)
        .fetch_one(&mut *deletion)
        .await
        .expect("lock project row for deletion");
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *deletion)
        .await
        .expect("identify project deletion lock");
    let resource = registry
        .resource_for(session_id)
        .await
        .expect("load session bound to project");
    assert_eq!(resource, project_id);
    let headers = json_headers();
    let create = super::handle(
        &registry,
        &storage,
        "code",
        session_id,
        Some(br#"{"title":"Must not follow deleted project"}"#),
        &headers,
    );
    let delete = async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let blocked: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND $1 = ANY(pg_blocking_pids(pid)))",
                )
                .bind(blocker)
                .fetch_one(&storage.pool)
                .await
                .expect("inspect blocked thread create");
                if blocked {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("thread create waits for project deletion lock");
        sqlx::query("DELETE FROM factory_projects WHERE id = $1::uuid")
            .bind(project_id)
            .execute(&mut *deletion)
            .await
            .expect("delete project");
        deletion.commit().await.expect("commit project deletion");
    };
    let (create_response, ()) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(5), create),
        delete,
    );
    let response = create_response.expect("thread create completes after project deletion");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let rows_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_threads WHERE metadata->>'factorySessionId' = $1",
    )
    .bind(session_id)
    .fetch_one(&storage.pool)
    .await
    .expect("count session thread rows after refused create");
    assert_eq!(rows_after, rows_before, "refused create must not insert a thread");
    assert_eq!(registry.thread_for(session_id).await.as_deref(), Some(thread_before.as_str()));
}

#[tokio::test]
async fn uuid_integration_resource_creates_with_a_single_database_connection() {
    let db = replay_db_rs::ReplayDb::start(
        replay_db_rs::ToolPaths::from_path().expect("locate replay-db tools"),
    )
    .await
    .expect("start isolated PostgreSQL oracle");
    let mut setup_storage = storage_at(&db.url());
    setup_storage.pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&db.url())
        .await
        .expect("connect single-connection setup pool");
    crate::fresh_schema::ensure_public_schema(&mut *setup_storage.pool.acquire().await.expect("schema connection"))
        .await
        .expect("create public schema");
    db.apply(include_str!("../../../../rust/parity/sql/web-project-source-control-fixtures.sql"))
        .await
        .expect("seed visible integration session");
    let mut storage = setup_storage;
    storage.integrations = &["github"];
    let session_id = "5c000000-0000-4000-8000-0000000000fa";
    let integration_resource = session_id;
    sqlx::query(
        "INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, visibility, sandbox_workdir, materialized_at, created_at, updated_at) \
         VALUES ($1::uuid, $2, '5c000000-0000-4000-8000-0000000000e1', '5c000000-0000-4000-8000-0000000000c1', 'local', 'local', 'work', 'main', 'shared', '/unused', now(), now(), now())",
    )
    .bind("5c000000-0000-4000-8000-0000000000fc")
    .bind(session_id)
    .execute(&storage.pool)
    .await
    .expect("seed source-control session with UUID resource");
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
           VALUES ($1, $2, 'Existing integration thread', $3, now(), now())"#,
    )
    .bind(session_id)
    .bind(integration_resource)
    .bind(json!({"factorySessionId":session_id,"ownerId":"scarlett-code"}))
    .execute(&storage.pool)
    .await
    .expect("seed existing session thread");
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        super::handle(
            &registry(),
            &storage,
            "code",
            session_id,
            Some(br#"{"title":"Single connection create"}"#),
            &json_headers(),
        ),
    )
    .await
    .expect("thread creation completes without reacquiring the single connection");
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read create response"),
    )
    .expect("decode create response");
    let created_id = body["id"].as_str().expect("created thread id");
    let (stored_resource, factory_session_id): (String, String) = sqlx::query_as(
        "SELECT \"resourceId\", metadata->>'factorySessionId' FROM scarlett_threads WHERE id = $1",
    )
    .bind(created_id)
    .fetch_one(&storage.pool)
    .await
    .expect("read created thread");
    assert_eq!(stored_resource, integration_resource);
    assert_eq!(factory_session_id, session_id);
}

#[tokio::test]
async fn thread_create_persists_metadata_atomically_without_orphans() {
    let db = replay_db_rs::ReplayDb::start(
        replay_db_rs::ToolPaths::from_path().expect("locate replay-db tools"),
    )
        .await
        .expect("start isolated PostgreSQL oracle");
    let registry = registry();
    let storage = storage_at(&db.url());
    let mut connection = storage.pool.acquire().await.expect("acquire database connection");
    crate::fresh_schema::ensure_public_schema(&mut *connection)
        .await
        .expect("create public schema");
    let session_id = "thread-create-transaction-session";
    let setup = json!({
        "sessionId": session_id,
        "resourceId": "local",
        "threadId": "thread-create-transaction-original",
        "tags": {"team": "synthetic"}
    });
    let started = super::super::lifecycle::handle(
        &registry,
        &storage,
        "code",
        Some(&setup),
        false,
        &json_headers(),
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK, "start session");
    let headers = json_headers();
    let success = super::handle(
        &registry,
        &storage,
        "code",
        session_id,
        Some(br#"{"title":"Atomic metadata"}"#),
        &headers,
    )
    .await;
    assert_eq!(success.status(), StatusCode::OK, "create thread");
    let bytes = axum::body::to_bytes(success.into_body(), usize::MAX)
        .await
        .expect("successful response body");
    let body: Value = serde_json::from_slice(&bytes).expect("successful response JSON");
    let created_id = body["id"].as_str().expect("created thread id").to_owned();
    let stored: Value = sqlx::query_scalar("SELECT metadata FROM scarlett_threads WHERE id = $1")
        .bind(&created_id)
        .fetch_one(&storage.pool)
        .await
        .expect("stored thread metadata");
    assert_eq!(stored["factorySessionId"], session_id);
    assert_eq!(stored["team"], "synthetic");
    assert_eq!(stored["ownerId"], "scarlett-code");
    assert_eq!(stored["createdBy"], "scarlett-code");
    assert_eq!(stored["currentModeId"], "build");
    assert_eq!(stored["currentModelId"], json!(registry.build_model));
    assert_eq!(stored["modelPersistenceVersion"], 2);
    let rows_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_threads WHERE metadata->>'factorySessionId' = $1",
    )
    .bind(session_id)
    .fetch_one(&storage.pool)
    .await
    .expect("count session thread rows before failure");
    assert_eq!(registry.thread_for(session_id).await.as_deref(), Some(created_id.as_str()));

    sqlx::raw_sql(
        "DROP TRIGGER IF EXISTS fail_thread_create_commit ON scarlett_threads; DROP FUNCTION IF EXISTS fail_thread_create_commit()",
    )
    .execute(&storage.pool)
    .await
    .expect("clear stale deferred failure trigger");
    sqlx::raw_sql(
        r#"CREATE OR REPLACE FUNCTION fail_thread_create_commit() RETURNS trigger
        LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'deferred thread create failure'; END $$;
        CREATE CONSTRAINT TRIGGER fail_thread_create_commit
        AFTER INSERT ON scarlett_threads DEFERRABLE INITIALLY DEFERRED
        FOR EACH ROW EXECUTE FUNCTION fail_thread_create_commit()"#,
    )
    .execute(&storage.pool)
    .await
    .expect("install deferred failure trigger");
    let failed = super::handle(
        &registry,
        &storage,
        "code",
        session_id,
        Some(br#"{"title":"Must roll back"}"#),
        &headers,
    )
    .await;
    let failure_status = failed.status();
    let failed_bytes = axum::body::to_bytes(failed.into_body(), usize::MAX)
        .await
        .expect("failed response body");
    let failure_body: Value = serde_json::from_slice(&failed_bytes).expect("failed response JSON");
    let rows_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_threads WHERE metadata->>'factorySessionId' = $1",
    )
    .bind(session_id)
    .fetch_one(&storage.pool)
    .await
    .expect("count session thread rows after failure");
    let binding_after = registry.thread_for(session_id).await;
    sqlx::raw_sql(
        "DROP TRIGGER fail_thread_create_commit ON scarlett_threads; DROP FUNCTION fail_thread_create_commit()",
    )
    .execute(&storage.pool)
    .await
    .expect("remove deferred failure trigger");
    assert_eq!(failure_status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(failure_body["error"], "error creating controller thread");
    assert_eq!(rows_after, rows_before, "failed create must not leave a thread row");
    assert_eq!(binding_after.as_deref(), Some(created_id.as_str()));
}
