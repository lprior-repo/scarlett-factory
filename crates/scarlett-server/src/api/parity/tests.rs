use std::error::Error;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use chrono::{Duration, Utc};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use uuid::Uuid;

use super::principal::{ApiPrincipal, CredentialKind, CredentialStore, NewCredential, PrincipalKind};
use super::project::ProjectScope;

struct Fixture {
    pool: PgPool,
    schema: String,
    project: Uuid,
    other_project: Uuid,
}

impl Fixture {
    async fn new() -> Result<Self, Box<dyn Error>> {
        let url = std::env::var("DATABASE_URL")
            .map_err(|_| "DATABASE_URL is required; run this test through the disposable PostgreSQL lab")?;
        if std::env::var("SCARLETT_PG_TEST_URL").is_err() {
            return Err("SCARLETT_PG_TEST_URL is required; refusing a non-lab database".into());
        }
        let schema = format!("f2_{}", Uuid::new_v4().simple());
        let options = url
            .parse::<PgConnectOptions>()?
            .options([("search_path", schema.as_str())]);
        let pool = PgPoolOptions::new().max_connections(2).connect_with(options).await?;
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&pool)
            .await?;
        sqlx::raw_sql(include_str!("../../../../../migrations/0310-api-credentials.sql"))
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
        Ok(Self { pool, schema, project, other_project })
    }

    async fn insert(
        &self,
        token: &str,
        kind: CredentialKind,
        projects: &[Uuid],
        run_id: Option<Uuid>,
        expires_at: chrono::DateTime<Utc>,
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
                created_at: Utc::now(),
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

fn error_code(error: &super::error::ApiError) -> Option<&str> {
    match error {
        super::error::ApiError::Http(error) => error.code.as_deref(),
        super::error::ApiError::Validation(_) => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn credentials_enforce_expiry_revocation_projects_and_worker_runs() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let store = CredentialStore::new(fixture.pool.clone());
    let now = Utc::now();

    let missing = store.authenticate("missing", now).await.unwrap_err();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(error_code(&missing), Some("access_token_invalid"));

    fixture
        .insert("expired", CredentialKind::Token, &[fixture.project], None, now - Duration::seconds(1))
        .await?;
    let expired = store.authenticate("expired", now).await.unwrap_err();
    assert_eq!(error_code(&expired), Some("access_token_expired"));

    let revoked_id = fixture
        .insert("revoked", CredentialKind::Session, &[fixture.project], None, now + Duration::hours(1))
        .await?;
    assert!(store.revoke_session(revoked_id, "org", "user", now).await?);
    let revoked = store.authenticate_session("revoked", now).await.unwrap_err();
    assert_eq!(error_code(&revoked), Some("access_token_invalid"));

    fixture
        .insert("live-session", CredentialKind::Session, &[fixture.project], None, now + Duration::hours(1))
        .await?;
    let wrong_channel = store.authenticate("live-session", now).await.unwrap_err();
    assert_eq!(error_code(&wrong_channel), Some("access_token_invalid"));
    assert!(store.authenticate_session("live-session", now).await.is_ok());

    fixture
        .insert("valid", CredentialKind::Token, &[fixture.project], None, now + Duration::hours(1))
        .await?;
    let cookie_channel = store.authenticate_session("valid", now).await.unwrap_err();
    assert_eq!(error_code(&cookie_channel), Some("access_token_invalid"));
    let principal = store.authenticate("valid", now).await?;
    assert_eq!(principal.org_id(), "org");
    assert_eq!(ProjectScope::resolve(&fixture.pool, &principal, Some(&fixture.project.to_string())).await?.project_id(), fixture.project);
    let wrong_project = ProjectScope::resolve(&fixture.pool, &principal, Some(&fixture.other_project.to_string())).await.unwrap_err();
    assert_eq!(wrong_project.status(), StatusCode::NOT_FOUND);
    assert_eq!(error_code(&wrong_project), Some("project_not_found"));

    let run_a = Uuid::new_v4();
    fixture
        .insert("worker", CredentialKind::Worker, &[fixture.project], Some(run_a), now + Duration::hours(1))
        .await?;
    let worker = store.authenticate("worker", now).await?;
    assert!(matches!(worker.kind(), PrincipalKind::Worker { run_id, .. } if *run_id == run_a));
    assert!(worker.require_worker_run(run_a).is_ok());
    assert_eq!(worker.require_worker_run(Uuid::new_v4()).unwrap_err().status(), StatusCode::FORBIDDEN);

    let request = fixture.request(None)?;
    let unauthenticated = ApiPrincipal::resolve(&fixture.pool, &request, now).await.unwrap_err();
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
    let request = Request::builder()
        .uri("/api/v1/user")
        .header("host", "localhost:4111")
        .header("origin", "http://localhost:4111")
        .body(Body::empty())?;
    let principal = ApiPrincipal::resolve(&fixture.pool, &request, Utc::now()).await?;
    assert_eq!(principal.org_id(), "local");
    assert_eq!(principal.user_id(), "local");
    assert_eq!(principal.projects(), &[local_project]);
    assert!(matches!(principal.kind(), PrincipalKind::Local));
    Ok(())
}
