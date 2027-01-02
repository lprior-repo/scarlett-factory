use std::error::Error;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use jiff::{Timestamp, ToSpan as _};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt as _;
use uuid::Uuid;

use super::principal::{
    ApiPrincipal, CredentialKind, CredentialStore, NewCredential, PrincipalKind,
};
use super::project::ProjectScope;
use crate::connection_metadata::ConnectionMetadata;
use std::net::{IpAddr, SocketAddr};

struct Fixture {
    pool: PgPool,
    schema: String,
    project: Uuid,
    other_project: Uuid,
}

impl Fixture {
    async fn new() -> Result<Self, Box<dyn Error>> {
        let url = std::env::var("DATABASE_URL").map_err(
            |_| "DATABASE_URL is required; run this test through the disposable PostgreSQL lab",
        )?;
        if std::env::var("SCARLETT_PG_TEST_URL").is_err() {
            return Err("SCARLETT_PG_TEST_URL is required; refusing a non-lab database".into());
        }
        let schema = format!("f2_{}", Uuid::new_v4().simple());
        let options = url
            .parse::<PgConnectOptions>()?
            .options([("search_path", schema.as_str())]);
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await?;
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&pool)
            .await?;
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
        sqlx::raw_sql(include_str!(
            "../../../../../migrations/0455-remote-sandboxes.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../../../migrations/0479-remote-sandbox-provisioning.sql"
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
        for id in [project, other_project] {
            sqlx::query(
                "INSERT INTO projects \
                 (id, org_id, created_by, name, created_at, updated_at) \
                 VALUES ($1, 'org', 'user', 'fixture', now(), now())",
            )
            .bind(id)
            .execute(&pool)
            .await?;
        }
        Ok(Self {
            pool,
            schema,
            project,
            other_project,
        })
    }

    async fn insert(
        &self,
        token: &str,
        kind: CredentialKind,
        projects: &[Uuid],
        run_id: Option<Uuid>,
        expires_at: Timestamp,
    ) -> Result<Uuid, Box<dyn Error>> {
        self.insert_with_inventory(token, kind, projects, run_id, expires_at, false)
            .await
    }

    async fn insert_with_inventory(
        &self,
        token: &str,
        kind: CredentialKind,
        projects: &[Uuid],
        run_id: Option<Uuid>,
        expires_at: Timestamp,
        sandbox_inventory: bool,
    ) -> Result<Uuid, Box<dyn Error>> {
        self.insert_with_capabilities(
            token,
            kind,
            projects,
            run_id,
            expires_at,
            sandbox_inventory,
            false,
        )
        .await
    }

    async fn insert_with_capabilities(
        &self,
        token: &str,
        kind: CredentialKind,
        projects: &[Uuid],
        run_id: Option<Uuid>,
        expires_at: Timestamp,
        sandbox_inventory: bool,
        run_tools: bool,
    ) -> Result<Uuid, Box<dyn Error>> {
        let id = Uuid::new_v4();
        CredentialStore::new(self.pool.clone())
            .insert(NewCredential {
                id,
                token,
                kind,
                org_id: "org",
                user_id: "user",
                project_ids: projects,
                default_project_id: None,
                run_id,
                sandbox_inventory,
                run_tools,
                expires_at,
                created_at: Timestamp::now(),
            })
            .await?;
        Ok(id)
    }

    fn request(&self, authorization: Option<&str>) -> Result<Request, Box<dyn Error>> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .uri("/api/v1/user");
        if let Some(token) = authorization {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        Ok(builder.body(Body::empty())?)
    }
}

async fn mounted(
    fixture: &Fixture,
    method: &str,
    path: &str,
    token: Option<&str>,
    project: Option<Uuid>,
    peer: IpAddr,
) -> Result<Response, Box<dyn Error>> {
    mounted_with_host(
        fixture,
        method,
        path,
        token,
        project,
        peer,
        if peer.is_loopback() {
            "localhost:4111"
        } else {
            "api.example.com"
        },
    )
    .await
}

async fn mounted_with_host(
    fixture: &Fixture,
    method: &str,
    path: &str,
    token: Option<&str>,
    project: Option<Uuid>,
    peer: IpAddr,
    host: &str,
) -> Result<Response, Box<dyn Error>> {
    let origin = format!("http://{host}");
    let mut builder = axum::extract::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, host)
        .header(header::ORIGIN, origin);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(project) = project {
        builder = builder.header(ProjectScope::HEADER, project.to_string());
    }
    let mut request = builder.body(Body::empty())?;
    request.extensions_mut().insert(ConnectionMetadata::new(
        SocketAddr::new(peer, 12345),
        SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
    ));
    let app = axum::Router::new()
        .fallback(axum::routing::get(|| async {
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({"reached": true})),
            )
        }))
        .layer(axum::middleware::from_fn(crate::units::gate::handle))
        .layer(axum::Extension(fixture.pool.clone()));
    Ok(app.oneshot(request).await?)
}

async fn mounted_json(response: Response) -> Result<Value, Box<dyn Error>> {
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn run_api_error(body: &Value, request_id: &str, status: u16, detail: &str, code: Option<&str>) {
    assert_eq!(body["request_id"], request_id);
    let error = &body["errors"][0];
    assert_eq!(error["status"], status.to_string());
    assert_eq!(
        error["title"],
        StatusCode::from_u16(status)
            .unwrap()
            .canonical_reason()
            .unwrap()
    );
    assert_eq!(error["detail"], detail);
    assert_eq!(error["request_id"], request_id);
    assert_eq!(error.get("code").and_then(Value::as_str), code);
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let schema = self.schema.clone();
        let pool = self.pool.clone();
        tokio::task::block_in_place(|| {
            let runtime = tokio::runtime::Handle::current();
            runtime.block_on(async move {
                let result = sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
                    .execute(&pool)
                    .await;
                if let Err(error) = result {
                    eprintln!("failed to drop F2 fixture schema: {error}");
                }
            });
        });
    }
}

#[tokio::test]
async fn principal_resolution_is_send_for_handlers() {
    let pool = PgPool::connect_lazy("postgres://localhost/scarlett").unwrap();
    let request = Request::new(Body::empty());
    fn assert_send<T: Send>(_: T) {}
    assert_send(ApiPrincipal::resolve(&pool, &request, Timestamp::now()));
}

fn error_code(error: &super::error::ApiError) -> Option<&str> {
    match error {
        super::error::ApiError::Http(error) => error.code.as_deref(),
        super::error::ApiError::Validation { .. } => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn credentials_enforce_expiry_revocation_projects_and_worker_runs()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let store = CredentialStore::new(fixture.pool.clone());
    let now = Timestamp::now();

    let missing = store.authenticate("missing", now).await.unwrap_err();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(error_code(&missing), Some("access_token_invalid"));

    fixture
        .insert(
            "expired",
            CredentialKind::Token,
            &[fixture.project],
            None,
            now.checked_sub(1.seconds())
                .unwrap_or_else(|error| panic!("timestamp: {error}")),
        )
        .await?;
    let expired = store.authenticate("expired", now).await.unwrap_err();
    assert_eq!(error_code(&expired), Some("access_token_expired"));

    let revoked_id = fixture
        .insert(
            "revoked",
            CredentialKind::Session,
            &[fixture.project],
            None,
            now.checked_add(1.hours())
                .unwrap_or_else(|error| panic!("timestamp: {error}")),
        )
        .await?;
    assert!(store.revoke_session(revoked_id, "org", "user", now).await?);
    let revoked = store
        .authenticate_session("revoked", now)
        .await
        .unwrap_err();
    assert_eq!(error_code(&revoked), Some("access_token_invalid"));

    fixture
        .insert(
            "live-session",
            CredentialKind::Session,
            &[fixture.project],
            None,
            now.checked_add(1.hours())
                .unwrap_or_else(|error| panic!("timestamp: {error}")),
        )
        .await?;
    let wrong_channel = store.authenticate("live-session", now).await.unwrap_err();
    assert_eq!(error_code(&wrong_channel), Some("access_token_invalid"));
    assert!(
        store
            .authenticate_session("live-session", now)
            .await
            .is_ok()
    );

    fixture
        .insert(
            "valid",
            CredentialKind::Token,
            &[fixture.project],
            None,
            now.checked_add(1.hours())
                .unwrap_or_else(|error| panic!("timestamp: {error}")),
        )
        .await?;
    let cookie_channel = store.authenticate_session("valid", now).await.unwrap_err();
    assert_eq!(error_code(&cookie_channel), Some("access_token_invalid"));
    let principal = store.authenticate("valid", now).await?;
    assert_eq!(principal.org_id(), "org");
    assert_eq!(
        ProjectScope::resolve(
            &fixture.pool,
            &principal,
            Some(&fixture.project.to_string())
        )
        .await?
        .project_id(),
        fixture.project
    );
    let wrong_project = ProjectScope::resolve(
        &fixture.pool,
        &principal,
        Some(&fixture.other_project.to_string()),
    )
    .await
    .unwrap_err();
    assert_eq!(wrong_project.status(), StatusCode::NOT_FOUND);
    assert_eq!(error_code(&wrong_project), Some("project_not_found"));

    let run_a = Uuid::new_v4();
    fixture
        .insert(
            "worker",
            CredentialKind::Worker,
            &[fixture.project],
            Some(run_a),
            now.checked_add(1.hours())
                .unwrap_or_else(|error| panic!("timestamp: {error}")),
        )
        .await?;
    let worker = store.authenticate("worker", now).await?;
    assert!(matches!(worker.kind(), PrincipalKind::Worker { run_id, .. } if *run_id == run_a));
    assert!(!worker.run_tools());
    assert!(worker.require_worker_run(run_a).is_ok());
    fixture
        .insert_with_capabilities(
            "run-tools-worker",
            CredentialKind::Worker,
            &[fixture.project],
            Some(run_a),
            now.checked_add(1.hours())
                .unwrap_or_else(|error| panic!("timestamp: {error}")),
            false,
            true,
        )
        .await?;
    let capable_worker = store.authenticate("run-tools-worker", now).await?;
    assert!(capable_worker.run_tools());
    assert!(capable_worker.require_worker_run(run_a).is_ok());
    assert_eq!(
        worker
            .require_worker_run(Uuid::new_v4())
            .unwrap_err()
            .status(),
        StatusCode::FORBIDDEN
    );

    let request = fixture.request(None)?;
    let unauthenticated = ApiPrincipal::resolve(&fixture.pool, &request, now)
        .await
        .unwrap_err();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

    let mut mixed = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/v1/user")
        .header(header::AUTHORIZATION, "Basic malformed")
        .header(header::COOKIE, "scarlett_session=live-session")
        .body(Body::empty())?;
    mixed.extensions_mut().insert(ConnectionMetadata::new(
        SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 12345),
        SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
    ));
    let malformed = ApiPrincipal::resolve(&fixture.pool, &mixed, now)
        .await
        .unwrap_err();
    assert_eq!(malformed.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(error_code(&malformed), Some("access_token_invalid"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_request_resolves_local_principal_without_a_token() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let local_project = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects \
         (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1, 'local', 'local', 'local fixture', now(), now())",
    )
    .bind(local_project)
    .execute(&fixture.pool)
    .await?;
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/v1/user")
        .header("host", "localhost:4111")
        .header("origin", "http://localhost:4111")
        .body(Body::empty())?;
    request.extensions_mut().insert(ConnectionMetadata::new(
        SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 12345),
        SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
    ));
    let principal = ApiPrincipal::resolve(&fixture.pool, &request, Timestamp::now()).await?;
    assert_eq!(principal.org_id(), "local");
    assert_eq!(principal.user_id(), "local");
    assert!(principal.projects().is_empty());
    assert!(matches!(principal.kind(), PrincipalKind::Local));
    assert_eq!(
        ProjectScope::resolve(&fixture.pool, &principal, None)
            .await
            .unwrap_err()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        error_code(
            &ProjectScope::resolve(&fixture.pool, &principal, None)
                .await
                .unwrap_err()
        ),
        Some("project_required")
    );
    assert_eq!(
        ProjectScope::resolve(&fixture.pool, &principal, Some(&local_project.to_string()))
            .await?
            .project_id(),
        local_project
    );
    assert_eq!(
        ProjectScope::resolve(&fixture.pool, &principal, Some(&Uuid::nil().to_string()))
            .await
            .unwrap_err()
            .status(),
        StatusCode::NOT_FOUND
    );
    let other_local_project = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects \
         (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1, 'other', 'other', 'foreign fixture', now(), now())",
    )
    .bind(other_local_project)
    .execute(&fixture.pool)
    .await?;
    assert_eq!(
        ProjectScope::resolve(
            &fixture.pool,
            &principal,
            Some(&other_local_project.to_string())
        )
        .await
        .unwrap_err()
        .status(),
        StatusCode::NOT_FOUND
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::SEC_WEBSOCKET_PROTOCOL,
        format!("scarlett.project.{}", local_project).parse()?,
    );
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await?
            .project_id(),
        local_project
    );
    headers.clear();
    headers.insert(ProjectScope::HEADER, fixture.project.to_string().parse()?);
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await
            .unwrap_err()
            .status(),
        StatusCode::NOT_FOUND
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_and_credential_access_is_rechecked_on_every_request() -> Result<(), Box<dyn Error>>
{
    let fixture = Fixture::new().await?;
    let local_project = Uuid::new_v4();
    let insert_local = "INSERT INTO projects \
         (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1, 'local', 'local', 'local fixture', now(), now())";
    sqlx::query(insert_local)
        .bind(local_project)
        .execute(&fixture.pool)
        .await?;
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/v1/user")
        .header("host", "localhost:4111")
        .header("origin", "http://localhost:4111")
        .body(Body::empty())?;
    request.extensions_mut().insert(ConnectionMetadata::new(
        SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 12345),
        SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
    ));
    let principal = ApiPrincipal::resolve(&fixture.pool, &request, Timestamp::now()).await?;
    assert_eq!(
        ProjectScope::resolve(&fixture.pool, &principal, Some(&local_project.to_string()))
            .await?
            .project_id(),
        local_project
    );
    let unknown = Uuid::new_v4();
    let unknown_error =
        ProjectScope::resolve(&fixture.pool, &principal, Some(&unknown.to_string()))
            .await
            .unwrap_err();
    assert_eq!(unknown_error.status(), StatusCode::NOT_FOUND);
    assert_eq!(error_code(&unknown_error), Some("project_not_found"));
    sqlx::query("DELETE FROM projects WHERE id = $1")
        .bind(local_project)
        .execute(&fixture.pool)
        .await?;
    let deleted =
        ProjectScope::resolve(&fixture.pool, &principal, Some(&local_project.to_string()))
            .await
            .unwrap_err();
    assert_eq!(deleted.status(), StatusCode::NOT_FOUND);
    sqlx::query(insert_local)
        .bind(local_project)
        .execute(&fixture.pool)
        .await?;
    assert!(
        ProjectScope::resolve(&fixture.pool, &principal, Some(&local_project.to_string()))
            .await
            .is_ok()
    );

    let now = Timestamp::now();
    let store = CredentialStore::new(fixture.pool.clone());
    let credential = fixture
        .insert(
            "rechecked-session",
            CredentialKind::Session,
            &[fixture.project],
            None,
            now.checked_add(1.hours())?,
        )
        .await?;
    let token_principal = store.authenticate_session("rechecked-session", now).await?;
    assert_eq!(
        ProjectScope::resolve(
            &fixture.pool,
            &token_principal,
            Some(&fixture.project.to_string())
        )
        .await?
        .project_id(),
        fixture.project
    );
    let foreign = ProjectScope::resolve(
        &fixture.pool,
        &token_principal,
        Some(&fixture.other_project.to_string()),
    )
    .await
    .unwrap_err();
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
    sqlx::query("DELETE FROM projects WHERE id = $1")
        .bind(fixture.project)
        .execute(&fixture.pool)
        .await?;
    let deleted = ProjectScope::resolve(
        &fixture.pool,
        &token_principal,
        Some(&fixture.project.to_string()),
    )
    .await
    .unwrap_err();
    assert_eq!(deleted.status(), StatusCode::NOT_FOUND);
    assert!(store.revoke_session(credential, "org", "user", now).await?);
    let revoked = store
        .authenticate_session("rechecked-session", now)
        .await
        .unwrap_err();
    assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(error_code(&revoked), Some("access_token_invalid"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_project_selection_uses_the_same_scope_and_validation()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    fixture
        .insert(
            "websocket",
            CredentialKind::Token,
            &[fixture.project],
            None,
            Timestamp::now()
                .checked_add(1.hours())
                .unwrap_or_else(|error| panic!("timestamp: {error}")),
        )
        .await?;
    let principal = CredentialStore::new(fixture.pool.clone())
        .authenticate("websocket", Timestamp::now())
        .await?;
    let mut headers = HeaderMap::new();
    headers.insert(ProjectScope::HEADER, fixture.project.to_string().parse()?);
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await?
            .project_id(),
        fixture.project
    );
    headers.clear();
    headers.insert(
        axum::http::header::SEC_WEBSOCKET_PROTOCOL,
        format!("scarlett.v1,scarlett.project.{}", fixture.project).parse()?,
    );
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await?
            .project_id(),
        fixture.project
    );
    headers.clear();
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await
            .unwrap_err()
            .status(),
        StatusCode::BAD_REQUEST
    );
    headers.insert(
        axum::http::header::SEC_WEBSOCKET_PROTOCOL,
        "scarlett.project.malformed".parse()?,
    );
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await
            .unwrap_err()
            .status(),
        StatusCode::NOT_FOUND
    );
    headers.clear();
    headers.insert(
        ProjectScope::HEADER,
        fixture.other_project.to_string().parse()?,
    );
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await
            .unwrap_err()
            .status(),
        StatusCode::NOT_FOUND
    );
    headers.clear();
    headers.insert(
        axum::http::header::SEC_WEBSOCKET_PROTOCOL,
        format!("scarlett.project.{0},scarlett.project.{0}", fixture.project).parse()?,
    );
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await
            .unwrap_err()
            .status(),
        StatusCode::BAD_REQUEST
    );
    headers.clear();
    headers.insert(ProjectScope::HEADER, fixture.project.to_string().parse()?);
    headers.insert(
        axum::http::header::SEC_WEBSOCKET_PROTOCOL,
        format!("scarlett.project.{}", fixture.other_project).parse()?,
    );
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await
            .unwrap_err()
            .status(),
        StatusCode::BAD_REQUEST
    );
    headers.clear();
    headers.insert(ProjectScope::HEADER, fixture.project.to_string().parse()?);
    headers.insert(
        axum::http::header::SEC_WEBSOCKET_PROTOCOL,
        format!("scarlett.project.{}", fixture.project).parse()?,
    );
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await?
            .project_id(),
        fixture.project
    );
    headers.clear();
    headers.insert(
        axum::http::header::SEC_WEBSOCKET_PROTOCOL,
        format!("scarlett.project.{}", fixture.other_project).parse()?,
    );
    assert_eq!(
        ProjectScope::from_websocket_headers(&fixture.pool, &principal, &headers)
            .await
            .unwrap_err()
            .status(),
        StatusCode::NOT_FOUND
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn production_gate_rejects_credential_lifecycle_and_project_failures()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let remote = IpAddr::from([192, 0, 2, 1]);
    let local = IpAddr::from([127, 0, 0, 1]);
    let future = Timestamp::now().checked_add(1.hours())?;
    let expired = Timestamp::now().checked_sub(1.hours())?;
    fixture
        .insert(
            "expired",
            CredentialKind::Token,
            &[fixture.project],
            None,
            expired,
        )
        .await?;
    let revoked = fixture
        .insert(
            "revoked",
            CredentialKind::Token,
            &[fixture.project],
            None,
            future,
        )
        .await?;
    sqlx::query("UPDATE scarlett_api_credentials SET revoked_at = now() WHERE id = $1")
        .bind(revoked)
        .execute(&fixture.pool)
        .await?;
    fixture
        .insert(
            "valid",
            CredentialKind::Token,
            &[fixture.project],
            None,
            future,
        )
        .await?;

    for (path, token, peer, code) in [
        ("/api/v1/user", None, remote, None),
        (
            "/api/v1/user",
            Some("expired"),
            local,
            Some("access_token_expired"),
        ),
        (
            "/api/v1/user",
            Some("revoked"),
            local,
            Some("access_token_invalid"),
        ),
        (
            "/api/v1/user",
            Some("unknown"),
            local,
            Some("access_token_invalid"),
        ),
        ("/api/workflows", None, remote, None),
    ] {
        let response = mounted_with_host(
            &fixture,
            "GET",
            path,
            token,
            Some(fixture.project),
            peer,
            "localhost:4111",
        )
        .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
        let request_id = response
            .headers()
            .get(super::request_id::HEADER)
            .ok_or("missing x-request-id")?
            .to_str()?
            .to_owned();
        let body = mounted_json(response).await?;
        if path.starts_with("/api/v1/") {
            run_api_error(&body, &request_id, 401, "Authentication required.", code);
        } else {
            let mut expected = serde_json::json!({"error": "Authentication required."});
            if let Some(code) = code {
                expected["code"] = Value::String(code.to_owned());
            }
            assert_eq!(body, expected);
        }
    }

    let response = mounted(&fixture, "GET", "/api/v1/user", Some("valid"), None, local).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let request_id = response.headers()[super::request_id::HEADER]
        .to_str()?
        .to_owned();
    run_api_error(
        &mounted_json(response).await?,
        &request_id,
        400,
        "Select a project with X-Scarlett-Project.",
        Some("project_required"),
    );

    let response = mounted(
        &fixture,
        "GET",
        "/api/v1/user",
        Some("valid"),
        Some(fixture.other_project),
        local,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let request_id = response.headers()[super::request_id::HEADER]
        .to_str()?
        .to_owned();
    run_api_error(
        &mounted_json(response).await?,
        &request_id,
        404,
        "Project not found.",
        Some("project_not_found"),
    );

    for (project, status, detail, code) in [
        (
            None,
            StatusCode::BAD_REQUEST,
            "Select a project with X-Scarlett-Project.",
            "project_required",
        ),
        (
            Some(fixture.other_project),
            StatusCode::NOT_FOUND,
            "Project not found.",
            "project_not_found",
        ),
    ] {
        let response = mounted(
            &fixture,
            "GET",
            "/api/workflows",
            Some("valid"),
            project,
            local,
        )
        .await?;
        assert_eq!(response.status(), status);
        assert_eq!(
            mounted_json(response).await?,
            serde_json::json!({"error": detail, "code": code})
        );
    }

    for token in ["expired", "revoked", "unknown"] {
        let response = mounted_with_host(
            &fixture,
            "GET",
            "/api/auth/me",
            Some(token),
            None,
            remote,
            "localhost:4111",
        )
        .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{token}");
    }
    let mut malformed = axum::extract::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/auth/me")
        .header(header::HOST, "localhost:4111")
        .header(header::ORIGIN, "http://localhost:4111")
        .header(header::AUTHORIZATION, "Basic not-a-bearer")
        .body(Body::empty())?;
    malformed.extensions_mut().insert(ConnectionMetadata::new(
        SocketAddr::new(local, 12345),
        SocketAddr::new(local, 4111),
    ));
    let app = axum::Router::new()
        .fallback(axum::routing::get(|| async { StatusCode::OK }))
        .layer(axum::middleware::from_fn(crate::units::gate::handle))
        .layer(axum::Extension(fixture.pool.clone()));
    assert_eq!(
        app.oneshot(malformed).await?.status(),
        StatusCode::UNAUTHORIZED
    );

    let response = mounted(
        &fixture,
        "GET",
        "/api/system/packages",
        Some("valid"),
        None,
        remote,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        mounted_json(response).await?,
        serde_json::json!({"reached": true})
    );
    let response = mounted(
        &fixture,
        "GET",
        "/api/v1/user",
        Some("valid"),
        Some(fixture.project),
        remote,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        mounted_json(response).await?,
        serde_json::json!({"reached": true})
    );
    Ok(())
}

#[tokio::test]
async fn full_router_enforces_credentials_projects_and_worker_confinement()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let options = url.parse::<PgConnectOptions>()?;
    let schema = format!("f2_router_{}", Uuid::new_v4().simple());
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&pool)
        .await?;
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
    for id in [project, other_project] {
        sqlx::query(
            "INSERT INTO projects \
             (id, org_id, created_by, name, created_at, updated_at) \
             VALUES ($1, 'org', 'user', 'fixture', now(), now())",
        )
        .bind(id)
        .execute(&pool)
        .await?;
    }

    let future = Timestamp::now().checked_add(1.hours())?;
    let store = CredentialStore::new(pool.clone());
    for (token, kind, run_id, expires_at) in [
        (
            "expired",
            CredentialKind::Token,
            None,
            Timestamp::now().checked_sub(1.hours())?,
        ),
        ("revoked", CredentialKind::Token, None, future),
        ("valid", CredentialKind::Token, None, future),
        ("session", CredentialKind::Session, None, future),
        (
            "worker-a",
            CredentialKind::Worker,
            Some(Uuid::new_v4()),
            future,
        ),
        (
            "worker-b",
            CredentialKind::Worker,
            Some(Uuid::new_v4()),
            future,
        ),
    ] {
        let id = Uuid::new_v4();
        store
            .insert(NewCredential {
                id,
                token,
                kind,
                org_id: "org",
                user_id: "user",
                project_ids: &[project],
                default_project_id: None,
                run_id,
                sandbox_inventory: false,
                run_tools: false,
                expires_at,
                created_at: Timestamp::now(),
            })
            .await?;
        if token == "revoked" {
            sqlx::query("UPDATE scarlett_api_credentials SET revoked_at = now() WHERE id = $1")
                .bind(id)
                .execute(&pool)
                .await?;
        }
    }

    let mut storage = crate::units::agent_controller::test_support::storage_at(&url);
    storage.pool = pool.clone();
    let runtime = crate::units::DispatchRuntime::new(
        storage.pool.clone(),
        tokio::sync::watch::channel(false).1,
    );
    let app = crate::units::router::router_with_provider_registry(
        storage,
        std::sync::Arc::default(),
        std::sync::Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        runtime,
        crate::units::providers::ProviderRegistryConfig::default(),
    );

    async fn send(
        app: &axum::Router,
        path: &str,
        authorization: Option<&str>,
        cookie: Option<&str>,
        project: Option<Uuid>,
        peer: IpAddr,
    ) -> Result<Response, Box<dyn Error>> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri(path)
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, "http://localhost:4111");
        if let Some(value) = authorization {
            builder = builder.header(header::AUTHORIZATION, value);
        }
        if let Some(value) = cookie {
            builder = builder.header(header::COOKIE, value);
        }
        if let Some(value) = project {
            builder = builder.header(ProjectScope::HEADER, value.to_string());
        }
        let mut request = builder.body(Body::empty())?;
        request.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(peer, 12345),
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
        ));
        Ok(app.clone().oneshot(request).await?)
    }

    let local = IpAddr::from([127, 0, 0, 1]);
    let remote = IpAddr::from([192, 0, 2, 1]);
    let run_a = Uuid::new_v4();
    let path_a = format!("/api/logs/{run_a}?transportId=unconfigured");
    for (path, authorization, cookie, project, peer, status) in [
        (
            path_a.as_str(),
            None,
            None,
            Some(project),
            remote,
            StatusCode::UNAUTHORIZED,
        ),
        (
            path_a.as_str(),
            Some("Bearer unknown"),
            None,
            Some(project),
            local,
            StatusCode::UNAUTHORIZED,
        ),
        (
            path_a.as_str(),
            Some("Bearer expired"),
            None,
            Some(project),
            local,
            StatusCode::UNAUTHORIZED,
        ),
        (
            path_a.as_str(),
            Some("Bearer revoked"),
            None,
            Some(project),
            local,
            StatusCode::UNAUTHORIZED,
        ),
        (
            path_a.as_str(),
            Some("Basic malformed"),
            Some("scarlett_session=session"),
            Some(project),
            local,
            StatusCode::UNAUTHORIZED,
        ),
        (
            path_a.as_str(),
            Some("Bearer valid"),
            None,
            None,
            local,
            StatusCode::BAD_REQUEST,
        ),
        (
            path_a.as_str(),
            Some("Bearer valid"),
            None,
            Some(other_project),
            local,
            StatusCode::NOT_FOUND,
        ),
    ] {
        assert_eq!(
            send(&app, path, authorization, cookie, project, peer)
                .await?
                .status(),
            status,
            "{authorization:?} {path}"
        );
    }
    let response = send(
        &app,
        &path_a,
        Some("Bearer valid"),
        None,
        Some(project),
        local,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        mounted_json(response).await?,
        serde_json::json!({"logs":[],"total":0,"hasMore":false,"page":1,"perPage":100})
    );

    let worker_a = sqlx::query_scalar::<_, Uuid>(
        "SELECT run_id FROM scarlett_api_credentials WHERE token_hash = $1",
    )
    .bind(super::principal::hash_token("worker-a").as_slice())
    .fetch_one(&pool)
    .await?;
    let worker_b = sqlx::query_scalar::<_, Uuid>(
        "SELECT run_id FROM scarlett_api_credentials WHERE token_hash = $1",
    )
    .bind(super::principal::hash_token("worker-b").as_slice())
    .fetch_one(&pool)
    .await?;
    let worker_path_a = format!("/api/logs/{worker_a}?transportId=unconfigured");
    let worker_path_b = format!("/api/logs/{worker_b}?transportId=unconfigured");
    for (token, path, status) in [
        ("worker-a", worker_path_a.as_str(), StatusCode::OK),
        ("worker-a", worker_path_b.as_str(), StatusCode::FORBIDDEN),
        ("worker-b", worker_path_a.as_str(), StatusCode::FORBIDDEN),
        ("worker-b", worker_path_b.as_str(), StatusCode::OK),
    ] {
        assert_eq!(
            send(
                &app,
                path,
                Some(&format!("Bearer {token}")),
                None,
                Some(project),
                local,
            )
            .await?
            .status(),
            status,
            "{token} {path}"
        );
    }

    pool.close().await;
    db.stop().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn production_gate_scopes_stored_routes_to_credential_projects() -> Result<(), Box<dyn Error>>
{
    let fixture = Fixture::new().await?;
    fixture
        .insert(
            "valid",
            CredentialKind::Token,
            &[fixture.project],
            None,
            Timestamp::now().checked_add(1.hours())?,
        )
        .await?;
    crate::units::stored_agents::ensure_schema(&fixture.pool).await?;
    for table in ["scarlett_agents", "scarlett_agent_versions", "scarlett_favorites"] {
        sqlx::query(&format!("ALTER TABLE {table} ADD COLUMN org_id TEXT, ADD COLUMN project_id UUID"))
            .execute(&fixture.pool)
            .await?;
    }
    let mut storage =
        crate::units::agent_controller::test_support::storage_at(&std::env::var("DATABASE_URL")?);
    storage.pool = fixture.pool.clone();
    let runtime = crate::units::DispatchRuntime::new(
        storage.pool.clone(),
        tokio::sync::watch::channel(false).1,
    );
    let app = crate::units::router::router_with_provider_registry(
        storage,
        std::sync::Arc::default(),
        std::sync::Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        runtime,
        crate::units::providers::ProviderRegistryConfig::default(),
    );
    for (project, expected) in [
        (fixture.project, StatusCode::OK),
        (fixture.other_project, StatusCode::NOT_FOUND),
    ] {
        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri("/api/stored/agents")
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, "http://localhost:4111")
            .header(header::AUTHORIZATION, "Bearer valid")
            .header(ProjectScope::HEADER, project.to_string())
            .body(Body::empty())?;
        request.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 12345),
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
        ));
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), expected, "project {project}");
    }
    fixture.pool.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn production_gate_confines_workers_to_their_run_and_forbids_controls()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let run_a = Uuid::new_v4();
    let run_b = Uuid::new_v4();
    fixture
        .insert(
            "worker",
            CredentialKind::Worker,
            &[fixture.project],
            Some(run_a),
            Timestamp::now().checked_add(1.hours())?,
        )
        .await?;
    let local = IpAddr::from([127, 0, 0, 1]);
    let response = mounted(
        &fixture,
        "GET",
        &format!("/api/v1/runs/{run_a}"),
        Some("worker"),
        Some(fixture.project),
        local,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);

    for (method, suffix) in [
        ("GET", ""),
        ("POST", "/approve"),
        ("POST", "/deny"),
        ("POST", "/pause"),
        ("POST", "/unpause"),
        ("GET", "/timeline"),
    ] {
        let run = if suffix.is_empty() { run_b } else { run_a };
        let response = mounted(
            &fixture,
            method,
            &format!("/api/v1/runs/{run}{suffix}"),
            Some("worker"),
            Some(fixture.project),
            local,
        )
        .await?;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "{method} {suffix}"
        );
        let request_id = response.headers()[super::request_id::HEADER]
            .to_str()?
            .to_owned();
        run_api_error(
            &mounted_json(response).await?,
            &request_id,
            403,
            "Access denied.",
            None,
        );
    }
    Ok(())
}

async fn authenticate_inventory(
    fixture: &Fixture,
    method: axum::http::Method,
    path: &str,
    token: &str,
    project: Uuid,
) -> Result<Request, super::error::ApiError> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(ProjectScope::HEADER, project.to_string());
    builder = if token == "session" {
        builder.header(header::COOKIE, format!("scarlett_session={token}"))
    } else {
        builder.header(header::AUTHORIZATION, format!("Bearer {token}"))
    };
    let mut request = builder.body(Body::empty()).expect("valid authentication request");
    let method = request.method().clone();
    crate::units::gate::authenticate_with_pool(
        &mut request,
        &fixture.pool,
        &method,
        path,
        false,
        false,
    )
    .await?;
    Ok(request)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sandbox_inventory_authenticates_users_and_only_capable_workers()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let run_id = Uuid::new_v4();
    let expires_at = Timestamp::now().checked_add(1.hours())?;
    for (token, kind) in [
        ("session", CredentialKind::Session),
        ("token", CredentialKind::Token),
    ] {
        fixture
            .insert(token, kind, &[fixture.project], None, expires_at)
            .await?;
        for path in ["/api/v1/sandboxes", "/api/v1/sandboxes/provider-native-id"] {
            let request = authenticate_inventory(
                &fixture,
                axum::http::Method::GET,
                path,
                token,
                fixture.project,
            )
            .await?;
            let principal = request.extensions().get::<ApiPrincipal>().unwrap();
            match kind {
                CredentialKind::Session => {
                    assert!(matches!(principal.kind(), PrincipalKind::Session { .. }))
                }
                CredentialKind::Token => {
                    assert!(matches!(principal.kind(), PrincipalKind::Token { .. }))
                }
                CredentialKind::Worker => unreachable!(),
            }
            principal.require_user()?;
            assert_eq!(
                request
                    .extensions()
                    .get::<ProjectScope>()
                    .unwrap()
                    .project_id(),
                fixture.project
            );
        }
    }
    fixture
        .insert(
            "incapable",
            CredentialKind::Worker,
            &[fixture.project],
            Some(run_id),
            expires_at,
        )
        .await?;
    fixture
        .insert_with_inventory(
            "capable",
            CredentialKind::Worker,
            &[fixture.project],
            Some(run_id),
            expires_at,
            true,
        )
        .await?;
    for path in ["/api/v1/sandboxes", "/api/v1/sandboxes/provider-native-id"] {
        let error = authenticate_inventory(
            &fixture,
            axum::http::Method::GET,
            path,
            "incapable",
            fixture.project,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status(), StatusCode::FORBIDDEN);
        let request = authenticate_inventory(
            &fixture,
            axum::http::Method::GET,
            path,
            "capable",
            fixture.project,
        )
        .await?;
        let principal = request.extensions().get::<ApiPrincipal>().unwrap();
        assert!(
            matches!(principal.kind(), PrincipalKind::Worker { run_id: actual, .. } if *actual == run_id)
        );
        principal.require_sandbox_inventory()?;
        assert_eq!(
            principal.require_user().unwrap_err().status(),
            StatusCode::FORBIDDEN
        );
        for method in [axum::http::Method::HEAD, axum::http::Method::POST] {
            let error = authenticate_inventory(&fixture, method, path, "capable", fixture.project)
                .await
                .unwrap_err();
            assert_eq!(error.status(), StatusCode::FORBIDDEN);
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sandbox_inventory_authenticates_loopback_local_principals() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let local_project = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects \
         (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1, 'local', 'local', 'local inventory fixture', now(), now())",
    )
    .bind(local_project)
    .execute(&fixture.pool)
    .await?;
    for path in ["/api/v1/sandboxes", "/api/v1/sandboxes/provider-native-id"] {
        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .uri(path)
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, "http://localhost:4111")
            .header(ProjectScope::HEADER, local_project.to_string())
            .body(Body::empty())?;
        request.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 12345),
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
        ));
        crate::units::gate::authenticate_with_pool(
            &mut request,
            &fixture.pool,
            &axum::http::Method::GET,
            path,
            false,
            false,
        )
        .await?;
        let principal = request.extensions().get::<ApiPrincipal>().unwrap();
        assert!(matches!(principal.kind(), PrincipalKind::Local));
        principal.require_user()?;
        principal.require_sandbox_inventory()?;
        assert_eq!(
            request
                .extensions()
                .get::<ProjectScope>()
                .unwrap()
                .project_id(),
            local_project
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sandbox_inventory_rejects_malformed_paths_wrong_runs_and_other_projects()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let run_id = Uuid::new_v4();
    let other_run = Uuid::new_v4();
    let expires_at = Timestamp::now().checked_add(1.hours())?;
    fixture
        .insert_with_inventory(
            "capable",
            CredentialKind::Worker,
            &[fixture.project],
            Some(run_id),
            expires_at,
            true,
        )
        .await?;
    for path in [
        "/api/v1/sandboxes/".to_owned(),
        "/api/v1/sandboxes/id/extra".to_owned(),
        "/api/v1/sandboxes/%2F".to_owned(),
        "/api/v1/sandboxes/%ZZ".to_owned(),
        format!("/api/v1/sandboxes/id/runs/{run_id}"),
        format!("/api/v1/runs/{other_run}"),
        format!("/api/v1/runs/{run_id}/runs/{other_run}"),
    ] {
        let error = authenticate_inventory(
            &fixture,
            axum::http::Method::GET,
            &path,
            "capable",
            fixture.project,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let error = authenticate_inventory(
        &fixture,
        axum::http::Method::GET,
        "/api/v1/sandboxes",
        "capable",
        fixture.other_project,
    )
    .await
    .unwrap_err();
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn production_gate_refuses_workers_for_every_run_sandbox_operation()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let run_id = Uuid::new_v4();
    fixture
        .insert_with_inventory(
            "capable",
            CredentialKind::Worker,
            &[fixture.project],
            Some(run_id),
            Timestamp::now().checked_add(1.hours())?,
            true,
        )
        .await?;
    for suffix in [
        "preview",
        "ssh",
        "sandbox",
        "sandbox/services",
        "sandbox/files",
        "sandbox/file",
        "sandbox/vnc",
    ] {
        for method in ["GET", "POST", "PUT"] {
            let path = format!("/api/v1/runs/{run_id}/{suffix}");
            let response = mounted(
                &fixture,
                method,
                &path,
                Some("capable"),
                Some(fixture.project),
                IpAddr::from([127, 0, 0, 1]),
            )
            .await?;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn production_gate_distinguishes_loopback_from_remote_host_spoofing()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let local_project = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects \
         (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1, 'local', 'local', 'local mounted fixture', now(), now())",
    )
    .bind(local_project)
    .execute(&fixture.pool)
    .await?;
    let local = IpAddr::from([127, 0, 0, 1]);
    let remote = IpAddr::from([192, 0, 2, 1]);

    let response = mounted(&fixture, "GET", "/api/auth/me", None, None, local).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let response = mounted_with_host(
        &fixture,
        "GET",
        "/api/auth/me",
        None,
        None,
        remote,
        "localhost:4111",
    )
    .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        mounted_json(response).await?,
        serde_json::json!({"error": "Authentication required."})
    );

    let response = mounted(
        &fixture,
        "GET",
        "/api/workflows",
        None,
        Some(local_project),
        local,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let response = mounted_with_host(
        &fixture,
        "GET",
        "/api/workflows",
        None,
        Some(local_project),
        remote,
        "localhost:4111",
    )
    .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authorize_request_returns_the_authenticated_org_and_project() -> Result<(), Box<dyn Error>>
{
    let fixture = Fixture::new().await?;
    fixture
        .insert(
            "valid",
            CredentialKind::Token,
            &[fixture.project],
            None,
            Timestamp::now().checked_add(1.hours())?,
        )
        .await?;
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/v1/user")
        .header(header::AUTHORIZATION, "Bearer valid")
        .header(ProjectScope::HEADER, fixture.project.to_string())
        .body(Body::empty())?;
    let (principal, scope) = super::authorize_request(&fixture.pool, &request).await?;
    assert_eq!(principal.org_id(), "org");
    assert_eq!(principal.user_id(), "user");
    assert!(matches!(principal.kind(), PrincipalKind::Token { .. }));
    assert_eq!(scope.org_id(), "org");
    assert_eq!(scope.project_id(), fixture.project);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_operator_rejects_remote_peers_forwarded_headers_and_spoofed_hosts()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let local_project = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects \
         (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1, 'local', 'local', 'local fixture', now(), now())",
    )
    .bind(local_project)
    .execute(&fixture.pool)
    .await?;
    let remote = |request: &mut Request| {
        request.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(IpAddr::from([192, 0, 2, 1]), 12345),
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
        ));
    };
    let cases = [
        ("localhost:4111", "http://localhost:4111", None),
        ("example.com", "http://example.com", None),
        (
            "localhost:4111",
            "http://localhost:4111",
            Some("for=127.0.0.1;host=localhost;proto=http"),
        ),
    ];
    for (host, origin, forwarded) in cases {
        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .uri("/api/v1/user")
            .header("host", host)
            .header("origin", origin)
            .body(Body::empty())?;
        remote(&mut request);
        if let Some(forwarded) = forwarded {
            request
                .headers_mut()
                .insert("forwarded", forwarded.parse()?);
        }
        let error = ApiPrincipal::resolve(&fixture.pool, &request, Timestamp::now())
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    }
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/v1/user")
        .header("host", "localhost:4111")
        .header("origin", "http://localhost:4111")
        .header("x-forwarded-proto", "http")
        .body(Body::empty())?;
    request.extensions_mut().insert(ConnectionMetadata::new(
        SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 12345),
        SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
    ));
    let error = ApiPrincipal::resolve(&fixture.pool, &request, Timestamp::now())
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}
