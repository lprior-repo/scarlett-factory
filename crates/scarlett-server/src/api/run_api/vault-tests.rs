use std::error::Error;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use jiff::{Timestamp, ToSpan as _};
use serde_json::{Value, json};
use sqlx::{Connection as _, PgPool, postgres::PgPoolOptions};
use tower::ServiceExt as _;
use uuid::Uuid;

use super::vault::{DaytonaCheck, DaytonaProbe, DaytonaProbeError, VaultState, router};
use crate::connection_metadata::ConnectionMetadata;
use crate::fresh_schema::tests::Lab;
use crate::units::contract::principal::{CredentialKind, CredentialStore, NewCredential};
use crate::units::contract::request_id;
use crate::units::gate;
use scarlett_runtime::api_vault::{VaultScope, VaultStore};

#[tokio::test]
async fn resolved_vault_token_updates_shared_masker() -> Result<(), Box<dyn Error>> {
    use scarlett_runtime::api_vault::{SecretType, run_secrets::RunSecrets};
    let Some(fixture) = Fixture::open("run_secret_mask").await? else {
        return Ok(());
    };
    let store = VaultStore::from_config_key(fixture.pool.clone(), KEY)?;
    let scope = VaultScope::new("org", fixture.project.to_string())?;
    store.set_secret(&scope, "TOKEN", "quiet-value-42", SecretType::Token, None).await?;
    let resolver = RunSecrets::new(store, scope);
    let masker = resolver.masker();
    assert_eq!(masker.mask("value quiet-value-42")?, "value quiet-value-42");
    assert_eq!(resolver.resolve("TOKEN").await?, "quiet-value-42");
    assert_eq!(masker.mask("value quiet-value-42")?, "value ***");
    fixture.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn run_secrets_reject_non_tokens_and_unknown_names() -> Result<(), Box<dyn Error>> {
    use scarlett_runtime::api_vault::{SecretType, run_secrets::{RunSecrets, SecretError}};
    let Some(fixture) = Fixture::open("run_secret_unknown").await? else { return Ok(()); };
    let store = VaultStore::from_config_key(fixture.pool.clone(), KEY)?;
    let scope = VaultScope::new("org", fixture.project.to_string())?;
    let oauth = r#"{"tokens":{"access_token":"x","expires_at":"2027-01-01T00:00:00Z"},"config":{"auth_url":"https://example.com","token_url":"https://example.com","client_id":"x","scopes":[],"use_pkce":false}}"#;
    store.set_secret(&scope, "OAUTH", oauth, SecretType::Oauth, None).await?;
    let resolver = RunSecrets::new(store, scope);
    for name in ["OAUTH", "MISSING"] {
        assert!(matches!(resolver.resolve(name).await, Err(SecretError::Unknown(found)) if found == name));
    }
    fixture.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn dynamic_secrets_are_masked_and_reject_duplicate_names() -> Result<(), Box<dyn Error>> {
    use scarlett_runtime::api_vault::{SecretType, run_secrets::{RunSecrets, SecretError}};
    let Some(fixture) = Fixture::open("run_secret_dynamic").await? else { return Ok(()); };
    let store = VaultStore::from_config_key(fixture.pool.clone(), KEY)?;
    let scope = VaultScope::new("org", fixture.project.to_string())?;
    store.set_secret(&scope, "STORED", "stored-value", SecretType::Token, None).await?;
    let resolver = RunSecrets::new(store, scope);
    let masker = resolver.masker();
    resolver.register("DYNAMIC", "dynamic-value").await?;
    assert_eq!(masker.mask("dynamic-value")?, "***");
    assert_eq!(resolver.resolve("DYNAMIC").await?, "dynamic-value");
    assert!(matches!(resolver.register("DYNAMIC", "other").await, Err(SecretError::Duplicate(_))));
    assert!(matches!(resolver.register("STORED", "other").await, Err(SecretError::Duplicate(_))));
    fixture.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn cloned_run_secrets_share_resolution_and_masking() -> Result<(), Box<dyn Error>> {
    use scarlett_runtime::api_vault::{SecretType, run_secrets::RunSecrets};
    let Some(fixture) = Fixture::open("run_secret_shared").await? else { return Ok(()); };
    let store = VaultStore::from_config_key(fixture.pool.clone(), KEY)?;
    let scope = VaultScope::new("org", fixture.project.to_string())?;
    store.set_secret(&scope, "TOKEN", "shared-value", SecretType::Token, None).await?;
    let resolver = RunSecrets::new(store, scope);
    let shared = resolver.clone();
    let masker = resolver.masker();
    assert_eq!(shared.resolve("TOKEN").await?, "shared-value");
    assert_eq!(masker.mask("shared-value")?, "***");
    shared.register("NEW_TOKEN", "new-value").await?;
    assert_eq!(resolver.resolve("NEW_TOKEN").await?, "new-value");
    assert_eq!(masker.mask("new-value")?, "***");
    fixture.finish().await
}

const BODY_LIMIT: usize = 4_718_592;
const KEY: &str = "configuration_operations-test-encryption-key";

struct Fixture {
    lab: Lab,
    pool: PgPool,
    project: Uuid,
    other_project: Uuid,
    foreign_project: Uuid,
    token: String,
    app: Router,
}

impl Fixture {
    async fn open(tag: &str) -> Result<Option<Self>, Box<dyn Error>> {
        let Some(lab) = Lab::empty(tag).await? else {
            return Ok(None);
        };
        let pool = lab.pool.clone();
        let mut connection = pool.acquire().await?;
        let mut transaction = connection.begin().await?;
        VaultStore::ensure_schema_in(&mut transaction).await?;
        transaction.commit().await?;
        drop(connection);
        sqlx::raw_sql(include_str!(
            "../../../../../migrations/0310-api-credentials.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../../../migrations/0430-agent-run-tools.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../../../migrations/0440-agent-run-tools-scope.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE TABLE projects (\
             id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, \
             name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
        )
        .execute(&pool)
        .await?;
        let project = Uuid::new_v4();
        let other_project = Uuid::new_v4();
        let foreign_project = Uuid::new_v4();
        for (id, org) in [
            (project, "org"),
            (other_project, "org"),
            (foreign_project, "foreign"),
        ] {
            sqlx::query(
                "INSERT INTO projects \
                 (id, org_id, created_by, name, created_at, updated_at) \
                 VALUES ($1, $2, 'user', 'fixture', now(), now())",
            )
            .bind(id)
            .bind(org)
            .execute(&pool)
            .await?;
        }
        let token = format!("configuration_operations-{}", Uuid::new_v4());
        CredentialStore::new(pool.clone())
            .insert(NewCredential {
                id: Uuid::new_v4(),
                token: &token,
                kind: CredentialKind::Token,
                org_id: "org",
                user_id: "user",
                project_ids: &[project, other_project],
                default_project_id: None,
                run_id: None,
                sandbox_inventory: false,
                run_tools: false,
                expires_at: Timestamp::now() + 1.hour(),
                created_at: Timestamp::now(),
            })
            .await?;
        let app = app_for(pool.clone(), Arc::new(AcceptDaytona));
        Ok(Some(Self {
            lab,
            pool,
            project,
            other_project,
            foreign_project,
            token,
            app,
        }))
    }

    async fn finish(self) -> Result<(), Box<dyn Error>> {
        self.lab.finish().await
    }
}

fn app_for(pool: PgPool, probe: Arc<dyn DaytonaProbe>) -> Router {
    let store = VaultStore::from_config_key(pool.clone(), KEY)
        .unwrap_or_else(|error| panic!("store: {error}"));
    router(VaultState::new(Arc::new(store), probe))
        .layer(middleware::from_fn_with_state(pool, gate))
}

async fn gate(State(pool): State<PgPool>, mut request: Request, next: Next) -> Response {
    request.extensions_mut().insert(pool);
    gate::handle(request, next).await
}

async fn request(
    app: &Router,
    token: Option<&str>,
    method: Method,
    uri: &str,
    project: Option<Uuid>,
    body: Option<Value>,
) -> Result<(StatusCode, Option<String>, Value), Box<dyn Error>> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    if let Some(project) = project {
        builder = builder.header("x-scarlett-project", project.to_string());
    }
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let mut request = builder.body(body)?;
    request.extensions_mut().insert(ConnectionMetadata::new(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4321),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080),
    ));
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let request_id = response
        .headers()
        .get(request_id::HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = to_bytes(response.into_body(), BODY_LIMIT + 1).await?;
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, request_id, value))
}

fn assert_error(result: (StatusCode, Option<String>, Value), expected: StatusCode, detail: &str) {
    assert_eq!(result.0, expected);
    let request_id = result.1.unwrap_or_else(|| panic!("missing request id"));
    Uuid::parse_str(&request_id).unwrap_or_else(|error| panic!("request id: {error}"));
    assert_eq!(result.2["request_id"], json!(request_id));
    assert_eq!(
        result.2["errors"][0]["status"],
        json!(expected.as_u16().to_string())
    );
    assert_eq!(result.2["errors"][0]["detail"], json!(detail));
    assert_eq!(result.2["errors"][0]["request_id"], json!(request_id));
}

struct AcceptDaytona;

#[async_trait]
impl DaytonaProbe for AcceptDaytona {
    async fn check(&self, _api_key: &str) -> Result<DaytonaCheck, DaytonaProbeError> {
        Ok(DaytonaCheck::Valid)
    }
}

struct RejectDaytona;

#[async_trait]
impl DaytonaProbe for RejectDaytona {
    async fn check(&self, _api_key: &str) -> Result<DaytonaCheck, DaytonaProbeError> {
        Ok(DaytonaCheck::Invalid(
            "Daytona API key is missing required permissions".to_owned(),
        ))
    }
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn all_eight_operations_use_real_store_and_literal_run_api_shapes()
-> Result<(), Box<dyn Error>> {
    let Some(fixture) = Fixture::open("fb13all").await? else {
        return Ok(());
    };
    let app = &fixture.app;
    let token = Some(fixture.token.as_str());
    let project = Some(fixture.project);
    let result = request(app, token, Method::GET, "/api/v1/secrets", project, None).await?;
    assert_eq!((result.0, result.2), (StatusCode::OK, json!({"data": []})));
    let result = request(app, token, Method::GET, "/api/v1/variables", project, None).await?;
    assert_eq!((result.0, result.2), (StatusCode::OK, json!({"data": []})));
    let secret = json!({"name": "/tmp/test.pem", "value": "pem-data", "type": "file", "description": "Test certificate"});
    let result = request(
        app,
        token,
        Method::POST,
        "/api/v1/secrets",
        project,
        Some(secret),
    )
    .await?;
    assert_eq!(result.0, StatusCode::OK);
    assert_eq!(result.2["name"], json!("/tmp/test.pem"));
    assert_eq!(result.2["type"], json!("file"));
    assert_eq!(result.2["description"], json!("Test certificate"));
    assert!(result.2.get("value").is_none());
    assert!(result.2["created_at"].is_string());
    assert!(result.2["updated_at"].is_string());
    let token_body =
        json!({"name": "B_KEY", "value": "first-token", "type": "token", "description": "saved"});
    let result = request(
        app,
        token,
        Method::POST,
        "/api/v1/secrets",
        project,
        Some(token_body),
    )
    .await?;
    assert_eq!(result.0, StatusCode::OK);
    let update = json!({"name": "B_KEY", "value": "second-token", "type": "token"});
    let result = request(
        app,
        token,
        Method::POST,
        "/api/v1/secrets",
        project,
        Some(update),
    )
    .await?;
    assert_eq!(result.0, StatusCode::OK);
    assert_eq!(result.2["description"], json!("saved"));
    let result = request(app, token, Method::GET, "/api/v1/secrets", project, None).await?;
    assert_eq!(result.0, StatusCode::OK);
    assert_eq!(result.2["data"].as_array().map(Vec::len), Some(2));
    assert_eq!(result.2["data"][0]["name"], json!("/tmp/test.pem"));
    assert_eq!(result.2["data"][1]["name"], json!("B_KEY"));
    assert!(
        result.2["data"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|row| row.get("value").is_none()))
    );
    let oauth = json!({
        "name": "A_KEY",
        "value": json!({
            "tokens": {"access_token": "**redacted**", "refresh_token": null, "expires_at": "2027-01-02T00:00:00Z"},
            "config": {"auth_url": "https://issuer.example/authorize", "token_url": "https://issuer.example/token", "client_id": "client", "scopes": ["openid"], "redirect_uri": null, "use_pkce": true}
        }).to_string(),
        "type": "oauth",
        "description": "saved auth"
    });
    let result = request(
        app,
        token,
        Method::POST,
        "/api/v1/secrets",
        project,
        Some(oauth),
    )
    .await?;
    assert_eq!(result.0, StatusCode::OK);
    assert!(!result.2.to_string().contains("access-value"));
    let result = request(app, token, Method::GET, "/api/v1/secrets", project, None).await?;
    assert_eq!(result.2["data"].as_array().map(Vec::len), Some(3));
    assert_eq!(result.2["data"][0]["name"], json!("/tmp/test.pem"));
    assert_eq!(result.2["data"][1]["name"], json!("A_KEY"));
    assert_eq!(result.2["data"][1]["type"], json!("oauth"));
    assert_eq!(result.2["data"][1]["description"], json!("saved auth"));
    assert_eq!(result.2["data"][2]["name"], json!("B_KEY"));
    let stored: String = sqlx::query_scalar(
        "SELECT value_enc FROM scarlett_api_secrets WHERE org_id = 'org' AND project_id = $1 AND name = 'B_KEY'",
    )
    .bind(fixture.project.to_string())
    .fetch_one(&fixture.pool)
    .await?;
    assert!(!stored.contains("second-token"));
    let store = VaultStore::from_config_key(fixture.pool.clone(), KEY)?;
    let scope = VaultScope::new("org", fixture.project.to_string())?;
    assert_eq!(
        store.secret_value(&scope, "B_KEY").await?,
        Some("second-token".to_owned())
    );
    let variable =
        json!({"name": "DEPLOY_ENV", "value": "staging", "description": "Deployment target"});
    let created = request(
        app,
        token,
        Method::POST,
        "/api/v1/variables",
        project,
        Some(variable),
    )
    .await?;
    assert_eq!(created.0, StatusCode::OK);
    assert_eq!(created.2["value"], json!("staging"));
    assert_eq!(created.2["description"], json!("Deployment target"));
    let fetched = request(
        app,
        token,
        Method::GET,
        "/api/v1/variables/DEPLOY_ENV",
        project,
        None,
    )
    .await?;
    assert_eq!(fetched.2["value"], json!("staging"));
    let updated = request(
        app,
        token,
        Method::PUT,
        "/api/v1/variables/DEPLOY_ENV",
        project,
        Some(json!({"value": "production"})),
    )
    .await?;
    assert_eq!(updated.0, StatusCode::OK);
    assert_eq!(updated.2["value"], json!("production"));
    assert_eq!(updated.2["description"], json!("Deployment target"));
    assert_eq!(updated.2["created_at"], created.2["created_at"]);
    let listed = request(app, token, Method::GET, "/api/v1/variables", project, None).await?;
    assert_eq!(listed.2["data"][0]["name"], json!("DEPLOY_ENV"));
    assert_eq!(listed.2["data"][0]["value"], json!("production"));
    let deleted = request(
        app,
        token,
        Method::DELETE,
        "/api/v1/variables/DEPLOY_ENV",
        project,
        None,
    )
    .await?;
    assert_eq!(
        (deleted.0, deleted.2),
        (StatusCode::NO_CONTENT, Value::Null)
    );
    let missing = request(
        app,
        token,
        Method::GET,
        "/api/v1/variables/DEPLOY_ENV",
        project,
        None,
    )
    .await?;
    assert_error(
        missing,
        StatusCode::NOT_FOUND,
        "variable not found: DEPLOY_ENV",
    );
    let deleted = request(
        app,
        token,
        Method::DELETE,
        "/api/v1/secrets",
        project,
        Some(json!({"name": "/tmp/test.pem"})),
    )
    .await?;
    assert_eq!(
        (deleted.0, deleted.2),
        (StatusCode::NO_CONTENT, Value::Null)
    );
    let missing = request(
        app,
        token,
        Method::DELETE,
        "/api/v1/secrets",
        project,
        Some(json!({"name": "/tmp/test.pem"})),
    )
    .await?;
    assert_error(
        missing,
        StatusCode::NOT_FOUND,
        "secret not found: /tmp/test.pem",
    );
    let remaining = request(app, token, Method::GET, "/api/v1/secrets", project, None).await?;
    assert_eq!(remaining.0, StatusCode::OK);
    assert_eq!(remaining.2["data"].as_array().map(Vec::len), Some(2));
    fixture.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn validation_is_visible_and_never_echoes_secret_material() -> Result<(), Box<dyn Error>> {
    let Some(fixture) = Fixture::open("fb13validation").await? else {
        return Ok(());
    };
    let token = Some(fixture.token.as_str());
    let project = Some(fixture.project);
    let cases = [
        (
            json!({"name": "SESSION_SECRET", "value": "secret-value", "type": "token"}),
            "SESSION_SECRET is a bootstrap secret; configure it with process env or server.env",
        ),
        (
            json!({"name": "/tmp/key.pem", "value": "hunter2\0", "type": "file"}),
            "value contains a NUL character",
        ),
        (
            json!({"name": "OPENAI_CODEX", "value": "{not-json", "type": "oauth"}),
            "invalid oauth credential JSON",
        ),
        (
            json!({"name": "1OPENAI", "value": "{}", "type": "oauth"}),
            "invalid oauth credential JSON",
        ),
        (
            json!({"name": "relative.pem", "value": "x", "type": "file"}),
            "invalid secret name",
        ),
    ];
    for (input, detail) in cases {
        let result = request(
            &fixture.app,
            token,
            Method::POST,
            "/api/v1/secrets",
            project,
            Some(input),
        )
        .await?;
        assert!(!result.2.to_string().contains("hunter2"));
        assert!(!result.2.to_string().contains("secret-value"));
        assert_error(result, StatusCode::BAD_REQUEST, detail);
    }
    let result = request(
        &fixture.app,
        token,
        Method::POST,
        "/api/v1/variables",
        project,
        Some(json!({"name": "1BAD", "value": "nope"})),
    )
    .await?;
    assert_error(result, StatusCode::BAD_REQUEST, "invalid variable name");
    let result = request(
        &fixture.app,
        token,
        Method::POST,
        "/api/v1/variables",
        project,
        Some(json!({"name": "HAS_NUL", "value": "a\0b"})),
    )
    .await?;
    assert_error(
        result,
        StatusCode::BAD_REQUEST,
        "value contains a NUL character",
    );
    let result = request(
        &fixture.app,
        token,
        Method::POST,
        "/api/v1/variables",
        project,
        Some(json!({"name": "EMPTY_ALLOWED", "value": ""})),
    )
    .await?;
    assert_eq!(result.0, StatusCode::OK);
    assert_eq!(result.2["value"], json!(""));
    let result = request(
        &fixture.app,
        token,
        Method::GET,
        "/api/v1/variables/1BAD",
        project,
        None,
    )
    .await?;
    assert_error(result, StatusCode::BAD_REQUEST, "invalid variable name");
    let result = request(
        &fixture.app,
        token,
        Method::PUT,
        "/api/v1/variables/NEVER_MADE",
        project,
        Some(json!({"value": "x"})),
    )
    .await?;
    assert_error(
        result,
        StatusCode::NOT_FOUND,
        "variable not found: NEVER_MADE",
    );
    let result = request(
        &fixture.app,
        token,
        Method::DELETE,
        "/api/v1/variables/MISSING",
        project,
        None,
    )
    .await?;
    assert_error(result, StatusCode::NOT_FOUND, "variable not found: MISSING");
    fixture.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn projects_are_required_authorized_and_isolated() -> Result<(), Box<dyn Error>> {
    let Some(fixture) = Fixture::open("fb13scope").await? else {
        return Ok(());
    };
    let token = Some(fixture.token.as_str());
    let create = json!({"name": "SHARED_NAME", "value": "project-one", "type": "token"});
    let result = request(
        &fixture.app,
        token,
        Method::POST,
        "/api/v1/secrets",
        Some(fixture.project),
        Some(create),
    )
    .await?;
    assert_eq!(result.0, StatusCode::OK);
    let result = request(
        &fixture.app,
        token,
        Method::GET,
        "/api/v1/secrets",
        Some(fixture.other_project),
        None,
    )
    .await?;
    assert_eq!((result.0, result.2), (StatusCode::OK, json!({"data": []})));
    let result = request(
        &fixture.app,
        token,
        Method::DELETE,
        "/api/v1/secrets",
        Some(fixture.other_project),
        Some(json!({"name": "SHARED_NAME"})),
    )
    .await?;
    assert_error(
        result,
        StatusCode::NOT_FOUND,
        "secret not found: SHARED_NAME",
    );
    let result = request(
        &fixture.app,
        token,
        Method::GET,
        "/api/v1/secrets",
        Some(fixture.project),
        None,
    )
    .await?;
    assert_eq!(result.2["data"][0]["name"], json!("SHARED_NAME"));
    let result = request(
        &fixture.app,
        token,
        Method::GET,
        "/api/v1/secrets",
        Some(fixture.foreign_project),
        None,
    )
    .await?;
    assert_error(result, StatusCode::NOT_FOUND, "Project not found.");
    let result = request(
        &fixture.app,
        token,
        Method::GET,
        "/api/v1/secrets",
        None,
        None,
    )
    .await?;
    assert_error(
        result,
        StatusCode::BAD_REQUEST,
        "Select a project with X-Scarlett-Project.",
    );
    let result = request(
        &fixture.app,
        None,
        Method::GET,
        "/api/v1/secrets",
        Some(fixture.project),
        None,
    )
    .await?;
    assert_error(result, StatusCode::UNAUTHORIZED, "Authentication required.");
    fixture.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn daytona_probe_must_succeed_before_secret_write() -> Result<(), Box<dyn Error>> {
    let Some(fixture) = Fixture::open("fb13daytona").await? else {
        return Ok(());
    };
    let app = app_for(fixture.pool.clone(), Arc::new(RejectDaytona));
    let input = json!({"name": "DAYTONA_API_KEY", "value": "never-return-this", "type": "token"});
    let result = request(
        &app,
        Some(&fixture.token),
        Method::POST,
        "/api/v1/secrets",
        Some(fixture.project),
        Some(input),
    )
    .await?;
    assert!(!result.2.to_string().contains("never-return-this"));
    assert_error(
        result,
        StatusCode::UNPROCESSABLE_ENTITY,
        "Daytona API key is missing required permissions",
    );
    let result = request(
        &app,
        Some(&fixture.token),
        Method::GET,
        "/api/v1/secrets",
        Some(fixture.project),
        None,
    )
    .await?;
    assert_eq!((result.0, result.2), (StatusCode::OK, json!({"data": []})));
    fixture.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn malformed_and_oversized_bodies_are_visible_errors() -> Result<(), Box<dyn Error>> {
    let Some(fixture) = Fixture::open("fb13bodies").await? else {
        return Ok(());
    };
    for (method, uri, body, expected) in [
        (
            Method::POST,
            "/api/v1/secrets",
            Body::from("{"),
            StatusCode::BAD_REQUEST,
        ),
        (
            Method::POST,
            "/api/v1/variables",
            Body::from(vec![b' '; BODY_LIMIT + 1]),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ] {
        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {}", fixture.token))
            .header("content-type", "application/json")
            .header("x-scarlett-project", fixture.project.to_string())
            .body(body)?;
        request.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4321),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080),
        ));
        let response = fixture.app.clone().oneshot(request).await?;
        assert_eq!(response.status(), expected);
        assert!(response.headers().contains_key(request_id::HEADER));
    }
    fixture.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn database_errors_are_visible_and_do_not_report_success() -> Result<(), Box<dyn Error>> {
    let Some(fixture) = Fixture::open("fb13errors").await? else {
        return Ok(());
    };
    sqlx::query("DROP TABLE public.scarlett_api_variables")
        .execute(&fixture.pool)
        .await?;
    let result = request(
        &fixture.app,
        Some(&fixture.token),
        Method::GET,
        "/api/v1/variables",
        Some(fixture.project),
        None,
    )
    .await?;
    assert_error(result, StatusCode::INTERNAL_SERVER_ERROR, "database error");
    let result = request(
        &fixture.app,
        Some(&fixture.token),
        Method::GET,
        "/api/v1/secrets",
        Some(fixture.project),
        None,
    )
    .await?;
    assert_eq!(result.0, StatusCode::OK);
    sqlx::query("DROP TABLE public.scarlett_api_secrets")
        .execute(&fixture.pool)
        .await?;
    let result = request(
        &fixture.app,
        Some(&fixture.token),
        Method::GET,
        "/api/v1/secrets",
        Some(fixture.project),
        None,
    )
    .await?;
    assert_error(
        result,
        StatusCode::INTERNAL_SERVER_ERROR,
        "secret store operation failed",
    );
    fixture.finish().await
}

async fn ensure_schema_twice(pool: PgPool) -> Result<(), sqlx::Error> {
    for _ in 0..2 {
        let mut transaction = pool.begin().await?;
        VaultStore::ensure_schema_in(&mut transaction).await?;
        transaction.commit().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn concurrent_and_repeated_schema_setup_is_idempotent() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::empty("fb13schema").await? else {
        return Ok(());
    };
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(lab.pool.connect_options().as_ref().clone())
        .await?;
    let results =
        futures_util::future::join_all((0..4).map(|_| ensure_schema_twice(pool.clone()))).await;
    for result in results {
        result?;
    }
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' \
         AND tablename IN ('scarlett_api_secrets', 'scarlett_api_variables') ORDER BY tablename",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(tables, ["scarlett_api_secrets", "scarlett_api_variables"]);
    pool.close().await;
    lab.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn failed_schema_setup_rolls_back_both_tables() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::empty("fb13rollback").await? else {
        return Ok(());
    };
    sqlx::query("CREATE VIEW public.scarlett_api_variables AS SELECT 1 AS org_id")
        .execute(&lab.pool)
        .await?;
    let mut connection = lab.pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    let result = VaultStore::ensure_schema_in(&mut transaction).await;
    assert!(result.is_err());
    transaction.rollback().await?;
    drop(connection);
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' \
         AND tablename IN ('scarlett_api_secrets', 'scarlett_api_variables')",
    )
    .fetch_all(&lab.pool)
    .await?;
    assert!(tables.is_empty());
    let view_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_views WHERE schemaname = 'public' AND viewname = 'scarlett_api_variables')",
    )
    .fetch_one(&lab.pool)
    .await?;
    assert!(view_exists);
    lab.finish().await
}
