use super::*;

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

fn registry() -> Registry {
    let (_shutdown, receiver) = tokio::sync::watch::channel(false);
    Registry::new(receiver)
}

fn storage() -> ProjectReads {
    ProjectReads {
        pool: sqlx::PgPool::connect_lazy(&db_url()).expect("lazy pool"),
        split_window: crate::units::SplitWindow::default(),
        integrations: &[],
        session_repository_registered: false,
        version_control_configured: false,
        sessions: std::sync::Arc::new(dev::session_runtime::test_registry()),
        native_features: false,
        mcp_configuration: None,
        absent_integration_status: false,
        cold_session_integrations: None,
        cold_run_queue: false,
        sandbox_env_key: crate::units::SandboxEnvKey::from_config(
            "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
        )
        .expect("synthetic key"),
        cold_model_catalog: false,
        catalog_state: crate::catalog_environment::CatalogState::Unavailable,
        provider_check_client: reqwest::Client::new(),
        gitlab: None,
        github_webhook_secret: String::new(),
        github_app: None,
        gitlab_webhook_secret: String::new(),
        local_factory_settings: false,
        integrations_readiness: crate::units::IntegrationReadiness::new(
            sqlx::PgPool::connect_lazy(&db_url()).expect("lazy pool"),
            crate::units::SandboxEnvKey::from_config(
                "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            )
            .expect("synthetic key"),
        ),
        run_slots: factory_dispatcher::slots::SlotsLedger::new(),
        dispatch_limits: mastra_contracts::factory_dispatch_policy::DispatchLimits::new(
            Some(8.0),
            Some(2.0),
        ),
    }
}

const ROWS_SQL: &str = r#"
SELECT COALESCE(json_agg(json_build_object(
  'id', CASE WHEN id ~ '^[0-9a-f]{8}-' THEN '<uuid>' ELSE id END,
  'resourceId', "resourceId", 'title', title)
  ORDER BY "resourceId", title, id), '[]'::json)
FROM mastra_threads WHERE id LIKE 'thread-create-glm-%'
   OR "resourceId" IN ('local','foreign-synthetic','peer-user','thread-create-glm-self')
"#;

fn pin() -> Value {
    serde_json::from_slice(include_bytes!(
        "rust-controller-thread-create-glm-original.json"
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
    assert_eq!(
        std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
        Ok("yes")
    );
    assert_eq!(
        std::env::var("DATABASE_URL").ok().as_deref(),
        Some(db_url().as_str())
    );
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
