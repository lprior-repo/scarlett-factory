#![forbid(unsafe_code)]

use std::sync::Arc;

use async_trait::async_trait;
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::Request,
    http::{Method, StatusCode, request::Parts},
};
use scarlett_runtime::api_vault::{VaultScope, VaultStore};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tower::ServiceExt as _;
use uuid::Uuid;

#[path = "../src/api/fabro/vault.rs"]
mod vault;

use vault::{
    DaytonaCheck, DaytonaProbe, DaytonaProbeError, ErrorPort, FabroErrorEncoder,
    HttpError, PrincipalPort, ProjectPort, RequestIdPort, VaultPrincipal,
    VaultState, UuidRequestIds, router,
};

static DB_GUARD: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(1)));

struct Fixture {
    _db: tokio::sync::OwnedSemaphorePermit,
    pool: PgPool,
    project: String,
    other_project: String,
    app: Router,
}

struct TestPrincipal {
    principal: Result<VaultPrincipal, HttpError>,
}

#[async_trait]
impl PrincipalPort for TestPrincipal {
    async fn resolve(&self, _parts: &Parts) -> Result<VaultPrincipal, HttpError> {
        self.principal.clone()
    }
}

struct TestProjects;

#[async_trait]
impl ProjectPort for TestProjects {
    async fn resolve(
        &self,
        principal: &VaultPrincipal,
        requested: Option<&str>,
    ) -> Result<VaultScope, HttpError> {
        let project = requested.unwrap_or_else(|| panic!("route accepted a missing project header"));
        if !principal.projects().iter().any(|allowed| allowed == project) {
            return Err(HttpError::with_code(
                StatusCode::NOT_FOUND,
                "Project not found.",
                "project_not_found",
            ));
        }
        VaultScope::new(principal.org_id(), project)
            .map_err(|_| HttpError::new(StatusCode::BAD_REQUEST, "Invalid project"))
    }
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
        Ok(DaytonaCheck::Invalid("Daytona API key is missing required permissions".to_owned()))
    }
}

fn principal(projects: Vec<String>, default_project_id: Option<String>) -> VaultPrincipal {
    VaultPrincipal::new("org", "user", projects, default_project_id)
}

fn app_for(pool: PgPool, principal: VaultPrincipal, probe: Arc<dyn DaytonaProbe>) -> Router {
    let store = VaultStore::new(pool, [7_u8; 32]).unwrap_or_else(|error| panic!("store: {error}"));
    router(VaultState::new(
        Arc::new(store),
        Arc::new(TestPrincipal { principal: Ok(principal) }),
        Arc::new(TestProjects),
        Arc::new(FabroErrorEncoder),
        Arc::new(UuidRequestIds),
        probe,
    ))
}

async fn database_url() -> String {
    std::env::var("SCARLETT_PG_TEST_URL")
        .unwrap_or_else(|_| panic!("SCARLETT_PG_TEST_URL is required; run this test through the PostgreSQL lab"))
}

async fn fixture() -> Fixture {
    let _db = DB_GUARD
        .clone()
        .acquire_owned()
        .await
        .unwrap_or_else(|error| panic!("database guard: {error}"));
    let url = database_url().await;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .unwrap_or_else(|error| panic!("connect: {error}"));
    let mut transaction = pool.begin().await.unwrap_or_else(|error| panic!("transaction: {error}"));
    VaultStore::ensure_schema_in(&mut transaction)
        .await
        .unwrap_or_else(|error| panic!("schema: {error}"));
    transaction.commit().await.unwrap_or_else(|error| panic!("schema commit: {error}"));
    let project = Uuid::new_v4().to_string();
    let other_project = Uuid::new_v4().to_string();
    let projects = vec![project.clone(), other_project.clone()];
    let app = app_for(pool.clone(), principal(projects, Some(project.clone())), Arc::new(AcceptDaytona));
    Fixture { _db, pool, project, other_project, app }
}

async fn request(
    app: &Router,
    method: Method,
    uri: &str,
    project: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Option<String>, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(project) = project {
        builder = builder.header("x-scarlett-project", project);
    }
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(builder.body(body).unwrap_or_else(|error| panic!("request: {error}")))
        .await
        .unwrap_or_else(|error| panic!("response: {error}"));
    let status = response.status();
    let request_id = response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = to_bytes(response.into_body(), vault::BODY_LIMIT + 1)
        .await
        .unwrap_or_else(|error| panic!("body: {error}"));
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("json: {error}"))
    };
    (status, request_id, value)
}

fn assert_error(status: StatusCode, request_id: Option<String>, body: Value, expected: StatusCode, detail: &str) {
    assert_eq!(status, expected);
    let request_id = request_id.unwrap_or_else(|| panic!("missing request id"));
    Uuid::parse_str(&request_id).unwrap_or_else(|error| panic!("request id: {error}"));
    assert_eq!(body["request_id"], json!(request_id));
    assert_eq!(body["errors"][0]["status"], json!(expected.as_u16().to_string()));
    assert_eq!(body["errors"][0]["detail"], json!(detail));
    assert_eq!(body["errors"][0]["request_id"], json!(request_id));
}

#[tokio::test]
async fn all_eight_operations_use_real_store_and_literal_fabro_shapes() {
    let fixture = fixture().await;
    let app = &fixture.app;
    let project = Some(fixture.project.as_str());

    let (status, _, body) = request(app, Method::GET, "/api/v1/secrets", project, None).await;
    assert_eq!((status, body), (StatusCode::OK, json!({"data": []})));
    let (status, _, body) = request(app, Method::GET, "/api/v1/variables", project, None).await;
    assert_eq!((status, body), (StatusCode::OK, json!({"data": []})));

    let secret = json!({"name": "/tmp/test.pem", "value": "pem-data", "type": "file", "description": "Test certificate"});
    let (status, _, first) = request(app, Method::POST, "/api/v1/secrets", project, Some(secret)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["name"], json!("/tmp/test.pem"));
    assert_eq!(first["type"], json!("file"));
    assert_eq!(first["description"], json!("Test certificate"));
    assert!(first.get("value").is_none());
    assert!(first["created_at"].is_string());
    assert!(first["updated_at"].is_string());

    let token = json!({"name": "B_KEY", "value": "first-token", "type": "token", "description": "saved"});
    let (status, _, _) = request(app, Method::POST, "/api/v1/secrets", project, Some(token)).await;
    assert_eq!(status, StatusCode::OK);
    let token_update = json!({"name": "B_KEY", "value": "second-token", "type": "token"});
    let (status, _, updated) = request(app, Method::POST, "/api/v1/secrets", project, Some(token_update)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["description"], json!("saved"));

    let (status, _, body) = request(app, Method::GET, "/api/v1/secrets", project, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().map(Vec::len), Some(2));
    assert_eq!(body["data"][0]["name"], json!("/tmp/test.pem"));
    assert_eq!(body["data"][1]["name"], json!("B_KEY"));
    assert!(body["data"].as_array().is_some_and(|rows| rows.iter().all(|row| row.get("value").is_none())));

    let oauth = json!({
        "name": "A_KEY",
        "value": json!({
            "tokens": {"access_token": "**redacted**", "refresh_token": null, "expires_at": "2027-01-02T00:00:00Z"},
            "config": {"auth_url": "https://issuer.example/authorize", "token_url": "https://issuer.example/token", "client_id": "client", "scopes": ["openid"], "redirect_uri": null, "use_pkce": true}
        }).to_string(),
        "type": "oauth",
        "description": "saved auth"
    });
    let (status, _, oauth_body) = request(app, Method::POST, "/api/v1/secrets", project, Some(oauth)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!oauth_body.to_string().contains("**redacted**"));
    let (status, _, body) = request(app, Method::GET, "/api/v1/secrets", project, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().map(Vec::len), Some(3));
    assert_eq!(body["data"][0]["name"], json!("/tmp/test.pem"));
    assert_eq!(body["data"][1]["name"], json!("A_KEY"));
    assert_eq!(body["data"][1]["type"], json!("oauth"));
    assert_eq!(body["data"][1]["description"], json!("saved auth"));
    assert_eq!(body["data"][2]["name"], json!("B_KEY"));
    assert!(body["data"].as_array().is_some_and(|rows| rows.iter().all(|row| row.get("value").is_none())));

    let stored: String = sqlx::query_scalar("SELECT value_enc FROM scarlett_api_secrets WHERE org_id = 'org' AND project_id = $1 AND name = 'B_KEY'")
        .bind(&fixture.project)
        .fetch_one(&fixture.pool)
        .await
        .unwrap_or_else(|error| panic!("encrypted value: {error}"));
    assert!(!stored.contains("second-token"));
    let store = VaultStore::new(fixture.pool.clone(), [7_u8; 32]).unwrap_or_else(|error| panic!("store: {error}"));
    let scope = VaultScope::new("org", &fixture.project).unwrap_or_else(|error| panic!("scope: {error}"));
    assert_eq!(store.secret_value(&scope, "B_KEY").await.ok(), Some(Some("second-token".to_owned())));

    let variable = json!({"name": "DEPLOY_ENV", "value": "staging", "description": "Deployment target"});
    let (status, _, created) = request(app, Method::POST, "/api/v1/variables", project, Some(variable)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(created["value"], json!("staging"));
    assert_eq!(created["description"], json!("Deployment target"));

    let (status, _, fetched) = request(app, Method::GET, "/api/v1/variables/DEPLOY_ENV", project, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["value"], json!("staging"));
    let update = json!({"value": "production"});
    let (status, _, updated) = request(app, Method::PUT, "/api/v1/variables/DEPLOY_ENV", project, Some(update)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["value"], json!("production"));
    assert_eq!(updated["description"], json!("Deployment target"));
    assert_eq!(updated["created_at"], created["created_at"]);

    let (status, _, body) = request(app, Method::GET, "/api/v1/variables", project, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"][0]["name"], json!("DEPLOY_ENV"));
    assert_eq!(body["data"][0]["value"], json!("production"));

    let (status, _, body) = request(app, Method::DELETE, "/api/v1/variables/DEPLOY_ENV", project, None).await;
    assert_eq!((status, body), (StatusCode::NO_CONTENT, Value::Null));
    let result = request(app, Method::GET, "/api/v1/variables/DEPLOY_ENV", project, None).await;
    assert_error(result.0, result.1, result.2, StatusCode::NOT_FOUND, "variable not found: DEPLOY_ENV");

    let delete = json!({"name": "/tmp/test.pem"});
    let (status, _, body) = request(app, Method::DELETE, "/api/v1/secrets", project, Some(delete)).await;
    assert_eq!((status, body), (StatusCode::NO_CONTENT, Value::Null));
    let result = request(app, Method::DELETE, "/api/v1/secrets", project, Some(json!({"name": "/tmp/test.pem"}))).await;
    assert_error(result.0, result.1, result.2, StatusCode::NOT_FOUND, "secret not found: /tmp/test.pem");

    let reopened = app_for(fixture.pool.clone(), principal(vec![fixture.project.clone()], None), Arc::new(AcceptDaytona));
    let (status, _, body) = request(&reopened, Method::GET, "/api/v1/secrets", Some(&fixture.project), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().map(Vec::len), Some(2));
    assert_eq!(body["data"][0]["name"], json!("A_KEY"));
    assert_eq!(body["data"][1]["name"], json!("B_KEY"));
}

#[tokio::test]
async fn validation_is_visible_and_never_echoes_secret_material() {
    let fixture = fixture().await;
    let app = &fixture.app;
    let project = Some(fixture.project.as_str());
    let cases = [
        (json!({"name": "SESSION_SECRET", "value": "secret-value", "type": "token"}), "SESSION_SECRET is a bootstrap secret; configure it with process env or server.env"),
        (json!({"name": "/tmp/key.pem", "value": "hunter2\0", "type": "file"}), "value contains a NUL character"),
        (json!({"name": "OPENAI_CODEX", "value": "{not-json", "type": "oauth"}), "invalid oauth credential JSON"),
        (json!({"name": "1OPENAI", "value": "{}", "type": "oauth"}), "invalid oauth credential JSON"),
        (json!({"name": "relative.pem", "value": "x", "type": "file"}), "invalid secret name"),
    ];
    for (input, detail) in cases {
        let result = request(app, Method::POST, "/api/v1/secrets", project, Some(input)).await;
        assert!(!result.2.to_string().contains("hunter2"));
        assert!(!result.2.to_string().contains("secret-value"));
        assert_error(result.0, result.1, result.2, StatusCode::BAD_REQUEST, detail);
    }
    let result = request(app, Method::POST, "/api/v1/variables", project, Some(json!({"name": "1BAD", "value": "nope"}))).await;
    assert_error(result.0, result.1, result.2, StatusCode::BAD_REQUEST, "invalid variable name");
    let result = request(app, Method::POST, "/api/v1/variables", project, Some(json!({"name": "HAS_NUL", "value": "a\0b"}))).await;
    assert_error(result.0, result.1, result.2, StatusCode::BAD_REQUEST, "value contains a NUL character");
    let (status, _, body) = request(app, Method::POST, "/api/v1/variables", project, Some(json!({"name": "EMPTY_ALLOWED", "value": ""}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["value"], json!(""));
    let result = request(app, Method::GET, "/api/v1/variables/1BAD", project, None).await;
    assert_error(result.0, result.1, result.2, StatusCode::BAD_REQUEST, "invalid variable name");
    let result = request(app, Method::PUT, "/api/v1/variables/NEVER_MADE", project, Some(json!({"value": "x"}))).await;
    assert_error(result.0, result.1, result.2, StatusCode::NOT_FOUND, "variable not found: NEVER_MADE");
    let result = request(app, Method::DELETE, "/api/v1/variables/MISSING", project, None).await;
    assert_error(result.0, result.1, result.2, StatusCode::NOT_FOUND, "variable not found: MISSING");
}

#[tokio::test]
async fn projects_are_required_authorized_and_isolated() {
    let fixture = fixture().await;
    let app = &fixture.app;
    let create = json!({"name": "SHARED_NAME", "value": "project-one", "type": "token"});
    let (status, _, _) = request(app, Method::POST, "/api/v1/secrets", Some(&fixture.project), Some(create)).await;
    assert_eq!(status, StatusCode::OK);

    let result = request(app, Method::GET, "/api/v1/secrets", Some(&fixture.other_project), None).await;
    assert_eq!(result.0, StatusCode::OK);
    assert_eq!(result.2, json!({"data": []}));
    let foreign_delete = json!({"name": "SHARED_NAME"});
    let result = request(app, Method::DELETE, "/api/v1/secrets", Some(&fixture.other_project), Some(foreign_delete)).await;
    assert_error(result.0, result.1, result.2, StatusCode::NOT_FOUND, "secret not found: SHARED_NAME");
    let (status, _, body) = request(app, Method::GET, "/api/v1/secrets", Some(&fixture.project), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"][0]["name"], json!("SHARED_NAME"));
    let result = request(app, Method::GET, "/api/v1/secrets", Some("not-allowed"), None).await;
    assert_error(result.0, result.1, result.2, StatusCode::NOT_FOUND, "Project not found.");

    let single = app_for(fixture.pool.clone(), principal(vec![fixture.project.clone()], None), Arc::new(AcceptDaytona));
    let result = request(&single, Method::GET, "/api/v1/secrets", None, None).await;
    assert_error(result.0, result.1, result.2, StatusCode::BAD_REQUEST, "Select a project with X-Scarlett-Project.");
    let with_default = app_for(fixture.pool.clone(), principal(vec![fixture.project.clone()], Some(fixture.project.clone())), Arc::new(AcceptDaytona));
    let result = request(&with_default, Method::GET, "/api/v1/secrets", None, None).await;
    assert_error(result.0, result.1, result.2, StatusCode::BAD_REQUEST, "Select a project with X-Scarlett-Project.");

    let unauthenticated = router(VaultState::new(
        Arc::new(VaultStore::new(fixture.pool.clone(), [7_u8; 32]).unwrap_or_else(|error| panic!("store: {error}"))),
        Arc::new(TestPrincipal { principal: Err(HttpError::new(StatusCode::UNAUTHORIZED, "Authentication required.")) }),
        Arc::new(TestProjects),
        Arc::new(FabroErrorEncoder) as Arc<dyn ErrorPort>,
        Arc::new(UuidRequestIds) as Arc<dyn RequestIdPort>,
        Arc::new(AcceptDaytona),
    ));
    let result = request(&unauthenticated, Method::GET, "/api/v1/secrets", None, None).await;
    assert_error(result.0, result.1, result.2, StatusCode::UNAUTHORIZED, "Authentication required.");
}

#[tokio::test]
async fn daytona_probe_must_succeed_before_secret_write() {
    let fixture = fixture().await;
    let app = app_for(
        fixture.pool.clone(),
        principal(vec![fixture.project.clone()], None),
        Arc::new(RejectDaytona),
    );
    let input = json!({"name": "DAYTONA_API_KEY", "value": "never-return-this", "type": "token"});
    let project = Some(fixture.project.as_str());
    let result = request(&app, Method::POST, "/api/v1/secrets", project, Some(input)).await;
    assert!(!result.2.to_string().contains("never-return-this"));
    assert_error(result.0, result.1, result.2, StatusCode::UNPROCESSABLE_ENTITY, "Daytona API key is missing required permissions");
    let (status, _, body) = request(&app, Method::GET, "/api/v1/secrets", project, None).await;
    assert_eq!((status, body), (StatusCode::OK, json!({"data": []})));
}

#[tokio::test]
async fn malformed_and_oversized_bodies_are_visible_errors() {
    let fixture = fixture().await;
    let malformed = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/secrets")
        .header("content-type", "application/json")
        .header("x-scarlett-project", &fixture.project)
        .body(Body::from("{"))
        .unwrap_or_else(|error| panic!("request: {error}"));
    let response = fixture.app.clone().oneshot(malformed).await.unwrap_or_else(|error| panic!("response: {error}"));
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = to_bytes(response.into_body(), vault::BODY_LIMIT).await.unwrap_or_else(|error| panic!("body: {error}"));
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("json: {error}"));
    assert_eq!(body["errors"][0]["detail"], json!("Invalid request body"));

    let oversized = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/variables")
        .header("content-type", "application/json")
        .header("x-scarlett-project", &fixture.project)
        .body(Body::from(vec![b' '; vault::BODY_LIMIT + 1]))
        .unwrap_or_else(|error| panic!("request: {error}"));
    let response = fixture.app.clone().oneshot(oversized).await.unwrap_or_else(|error| panic!("response: {error}"));
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(response.headers().contains_key("x-request-id"));
}

#[tokio::test]
async fn database_errors_are_visible_and_do_not_report_success() {
    let fixture = fixture().await;
    sqlx::query("DROP TABLE public.scarlett_api_variables")
        .execute(&fixture.pool)
        .await
        .unwrap_or_else(|error| panic!("drop: {error}"));
    let result = request(&fixture.app, Method::GET, "/api/v1/variables", Some(&fixture.project), None).await;
    assert_error(result.0, result.1, result.2, StatusCode::INTERNAL_SERVER_ERROR, "database error");
    let result = request(&fixture.app, Method::GET, "/api/v1/secrets", Some(&fixture.project), None).await;
    assert_eq!(result.0, StatusCode::OK);
    sqlx::query("DROP TABLE public.scarlett_api_secrets")
        .execute(&fixture.pool)
        .await
        .unwrap_or_else(|error| panic!("drop: {error}"));
    let result = request(&fixture.app, Method::GET, "/api/v1/secrets", Some(&fixture.project), None).await;
    assert_error(result.0, result.1, result.2, StatusCode::INTERNAL_SERVER_ERROR, "secret store operation failed");
}

#[tokio::test]
async fn operation_metadata_is_complete_and_unique() {
    assert_eq!(vault::OPERATIONS.len(), 8);
    let mut pairs = std::collections::BTreeSet::new();
    for operation in vault::OPERATIONS {
        assert!(!operation.public);
        assert_eq!(operation.body_limit, vault::BODY_LIMIT);
        assert!(pairs.insert((operation.method.as_http(), operation.path)));
    }
}
