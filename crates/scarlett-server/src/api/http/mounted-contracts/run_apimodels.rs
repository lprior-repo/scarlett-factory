use super::*;

#[path = "classifier_contracts.rs"]
mod classifier_contracts;

/// Seeds a project owned by the local identity. `model_scope` is the raw
/// `projects.model_scope` column value (`user`, `factory`, `hybrid`).
async fn seed_project(fx: &Fixture, model_scope: &str) -> TestResult<String> {
    let project = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'FB14 contract project', $2, now(), now())",
    )
    .bind(&project)
    .bind(model_scope)
    .execute(&fx.pool)
    .await?;
    Ok(project)
}

/// Encrypts and stores an api-key credential the same way the server's
/// credential writes do: a JSON string envelope inside the `data` jsonb column.
async fn seed_credential(
    fx: &Fixture,
    provider: &str,
    user_id: Option<&str>,
    key: &str,
) -> TestResult {
    let storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    let encrypted = storage
        .sandbox_env_key
        .encrypt(&json!({"type":"api_key","key":key}))?;
    sqlx::query(
        "INSERT INTO model_provider_credentials (id,org_id,user_id,provider,type,data,created_at,updated_at) \
         VALUES (gen_random_uuid(),'local',$1,$2,'api_key',$3,now(),now())",
    )
    .bind(user_id)
    .bind(provider)
    .bind(sqlx::types::Json(encrypted))
    .execute(&fx.pool)
    .await?;
    Ok(())
}

async fn with_project(
    router: &Router,
    method: Method,
    path: &str,
    project: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let host = "localhost";
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, host)
        .header(header::ORIGIN, format!("http://{host}"))
        .header("x-scarlett-project", project);
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&value)?)
        }
        None => Body::empty(),
    };
    let (parts, bytes) = router
        .clone()
        .oneshot(builder.body(body)?)
        .await?
        .into_parts();
    let bytes = to_bytes(bytes, 16 * 1024 * 1024).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((parts.status, body))
}

#[tokio::test]
async fn models_routes_require_a_known_project() -> TestResult {
    let fx = fixture().await?;
    let router = catalog_router(&fx);

    // No project header: rejected before any catalog work.
    let (status, _, body) = raw_project(&router, Method::GET, "/api/v1/models", None, None).await?;
    let body: Value = serde_json::from_slice(&body)?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["errors"][0]["code"], "project_required", "{body}");

    // Unknown project id.
    let (status, body) = with_project(
        &router,
        Method::GET,
        "/api/v1/models",
        &uuid::Uuid::new_v4().to_string(),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // Malformed (non-uuid) project id is also unknown, not a server error.
    let (status, body) =
        with_project(&router, Method::GET, "/api/v1/models", "not-a-uuid", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    Ok(())
}

#[tokio::test]
async fn models_and_providers_are_served_from_the_embedded_registry() -> TestResult {
    let fx = fixture().await?;
    let router = catalog_router(&fx);
    let project = seed_project(&fx, "hybrid").await?;

    let (status, providers) =
        with_project(&router, Method::GET, "/api/v1/providers", &project, None).await?;
    assert_eq!(status, StatusCode::OK, "{providers}");
    let listed = providers["data"]
        .as_array()
        .ok_or("providers listing omitted the data array")?;
    assert!(!listed.is_empty(), "embedded registry listed no providers");
    let openai = listed
        .iter()
        .find(|provider| provider["id"] == "openai")
        .ok_or("embedded registry omitted openai")?;
    assert!(
        openai["model_count"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "{openai}"
    );
    assert!(openai["base_url"].as_str().is_some(), "{openai}");

    let (status, models) =
        with_project(&router, Method::GET, "/api/v1/models", &project, None).await?;
    assert_eq!(status, StatusCode::OK, "{models}");
    assert!(
        models["data"]
            .as_array()
            .is_some_and(|models| !models.is_empty()),
        "{models}"
    );
    assert_eq!(models["meta"]["has_more"], json!(true), "{models}");

    // The routes are no longer the Typed501 stubs.
    let (status, body) = with_project(
        &router,
        Method::POST,
        "/api/v1/completions",
        &project,
        Some(json!({
            "provider": "no-such-provider",
            "model": "no-such-model",
            "messages": [{"role":"user","content":[{"type":"text","text":"hi"}]}],
            "stream": false
        })),
    )
    .await?;
    assert_ne!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    Ok(())
}

#[tokio::test]
async fn user_model_scope_hides_organization_credentials() -> TestResult {
    let fx = fixture().await?;
    let router = catalog_router(&fx);
    let hybrid = seed_project(&fx, "hybrid").await?;
    let personal = seed_project(&fx, "user").await?;
    // Organization-level key only; no personal row for the local user.
    seed_credential(&fx, "openai-codex", None, "synthetic-org-key").await?;

    let (status, hybrid_body) =
        with_project(&router, Method::GET, "/api/v1/providers", &hybrid, None).await?;
    assert_eq!(status, StatusCode::OK, "{hybrid_body}");
    let (status, personal_body) =
        with_project(&router, Method::GET, "/api/v1/providers", &personal, None).await?;
    assert_eq!(status, StatusCode::OK, "{personal_body}");

    let configured = |body: &Value| {
        body["data"]
            .as_array()
            .and_then(|providers| {
                providers
                    .iter()
                    .find(|provider| provider["id"] == "openai")
                    .map(|provider| provider["configured"].clone())
            })
            .unwrap_or(Value::Null)
    };
    assert_eq!(
        configured(&hybrid_body),
        json!(true),
        "hybrid scope should see the organization key: {hybrid_body}"
    );
    assert_eq!(
        configured(&personal_body),
        json!(false),
        "user scope must not see the organization key: {personal_body}"
    );

    // A personal key takes precedence and is visible in both scopes.
    seed_credential(&fx, "openai-codex", Some("local"), "synthetic-user-key").await?;
    let (status, personal_body) =
        with_project(&router, Method::GET, "/api/v1/providers", &personal, None).await?;
    assert_eq!(status, StatusCode::OK, "{personal_body}");
    assert_eq!(configured(&personal_body), json!(true), "{personal_body}");
    Ok(())
}
