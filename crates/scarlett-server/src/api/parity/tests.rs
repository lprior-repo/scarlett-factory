use std::error::Error;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use jiff::{Timestamp, ToSpan as _};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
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
        sqlx::query(
            "CREATE TABLE factory_projects (\
             id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, \
             name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
        )
        .execute(&pool)
        .await?;
        let project = Uuid::new_v4();
        let other_project = Uuid::new_v4();
        for id in [project, other_project] {
            sqlx::query(
                "INSERT INTO factory_projects \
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
                expires_at,
                created_at: Timestamp::now(),
            })
            .await?;
        Ok(id)
    }

    fn request(&self, authorization: Option<&str>) -> Result<Request, Box<dyn Error>> {
        let mut builder = Request::builder().uri("/api/v1/user");
        if let Some(token) = authorization {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        Ok(builder.body(Body::empty())?)
    }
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
    assert!(worker.require_worker_run(run_a).is_ok());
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
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_request_resolves_local_principal_without_a_token() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let local_project = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO factory_projects \
         (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1, 'local', 'local', 'local fixture', now(), now())",
    )
    .bind(local_project)
    .execute(&fixture.pool)
    .await?;
    let mut request = Request::builder()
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
    assert_eq!(principal.projects(), &[local_project]);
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
        "INSERT INTO factory_projects \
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
async fn local_operator_rejects_remote_peers_forwarded_headers_and_spoofed_hosts()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let local_project = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO factory_projects \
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
