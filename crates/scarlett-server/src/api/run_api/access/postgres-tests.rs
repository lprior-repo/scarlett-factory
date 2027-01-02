use std::error::Error;

use axum::http::header;
use sha2::Digest as _;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

use super::super::super::ScarlettCredentials;
use super::super::{AuthMethod, CredentialResolver as _};
use super::*;

fn authenticated(result: Result<AccessPrincipal, AuthError>) -> AccessPrincipal {
    result.unwrap_or_else(|error| panic!("authentication failed: {error:?}"))
}

fn listed(result: Result<Vec<CliSession>, SessionStoreError>) -> Vec<CliSession> {
    result.unwrap_or_else(|error| panic!("session listing failed: {error:?}"))
}

fn revoked(result: Result<bool, SessionStoreError>) -> bool {
    result.unwrap_or_else(|error| panic!("session revocation failed: {error:?}"))
}

const TOKEN: &str = concat!(
    "scarlett_dev_",
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
);

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

struct Fixture {
    pool: PgPool,
    schema: String,
}

impl Fixture {
    async fn new() -> Result<Self, Box<dyn Error>> {
        let url = std::env::var("DATABASE_URL").map_err(
            |_| "DATABASE_URL is required; run this test through the disposable PostgreSQL lab",
        )?;
        if std::env::var("SCARLETT_PG_TEST_URL").is_err() {
            return Err("SCARLETT_PG_TEST_URL is required; refusing a non-lab database".into());
        }
        let schema = format!("fb01_{}", Uuid::new_v4().simple());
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
            "../../../../../../migrations/0450-auth-sessions.sql"
        ))
        .execute(&pool)
        .await?;
        Ok(Self { pool, schema })
    }

    fn store(&self) -> PostgresCliSessions {
        PostgresCliSessions::new(self.pool.clone())
    }

    async fn drop(self) -> TestResult {
        let url = std::env::var("DATABASE_URL")?;
        let options = url.parse::<PgConnectOptions>()?;
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::query(&format!("DROP SCHEMA {} CASCADE", self.schema))
            .execute(&admin)
            .await?;
        admin.close().await;
        self.pool.close().await;
        Ok(())
    }
}

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap_or_else(|error| panic!("{error}"))
}

fn later(seconds: i64) -> Timestamp {
    now()
        .checked_add(jiff::Span::new().seconds(seconds))
        .unwrap_or_else(|error| panic!("{error}"))
}

fn principal(issuer: &str, subject: &str, login: &str) -> AccessPrincipal {
    AccessPrincipal {
        identity: AccessIdentity::new(issuer, subject),
        login: login.to_owned(),
        auth_method: AuthMethod::Github,
        name: String::new(),
        email: String::new(),
        avatar_url: String::new(),
        user_url: String::new(),
    }
}

async fn insert_session(
    fixture: &Fixture,
    token: &str,
    owner: &AccessPrincipal,
    user_agent: &str,
    expires_at: Timestamp,
    revoked_at: Option<Timestamp>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO scarlett_auth_sessions \
         (id, token_hash, issuer, subject, login, provider, user_agent, created_at, last_seen_at, expires_at, revoked_at) \
         VALUES ($1, $2, $3, $4, $5, 'github', $6, $7, $7, $8, $9)",
    )
    .bind(id)
    .bind(token_hash(token).as_slice())
    .bind(&owner.identity.issuer)
    .bind(&owner.identity.subject)
    .bind(&owner.login)
    .bind(user_agent)
    .bind(PgTimestamp(now()))
    .bind(PgTimestamp(expires_at))
    .bind(revoked_at.map(PgTimestamp))
    .execute(&fixture.pool)
    .await?;
    Ok(id)
}

macro_rules! fixture {
    () => {
        Fixture::new().await?
    };
}

#[tokio::test]
async fn dev_token_is_stateless_for_repeated_requests_and_any_user_agent() -> TestResult {
    let fixture = fixture!();
    let credentials = ScarlettCredentials {
        dev_token: Some(TOKEN.to_owned()),
        pool: fixture.pool.clone(),
    };
    for user_agent in ["run-api-cli/one", "run-api-cli/two", "browser", ""] {
        for _ in 0..2 {
            let request = axum::http::Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(axum::http::Method::GET)
                .uri("/api/v1/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(header::USER_AGENT, user_agent)
                .body(axum::body::Body::empty())?;
            let principal = authenticated(credentials.resolve(&request).await);
            assert_eq!(principal.login, "dev");
            assert_eq!(principal.auth_method, AuthMethod::DevToken);
        }
    }
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_auth_sessions")
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(rows, 0);
    assert!(
        listed(
            fixture
                .store()
                .active_sessions(&AccessIdentity::new("run_api:dev", "dev"), now())
                .await
        )
        .is_empty()
    );
    fixture.drop().await
}

#[tokio::test]
async fn lists_only_the_calling_principals_active_sessions() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("https://github.com", "dev", "dev");
    let other = principal("https://github.com", "other", "other");
    insert_session(
        &fixture,
        "one",
        &owner,
        "run-api-cli/one",
        later(3600),
        None,
    )
    .await?;
    insert_session(
        &fixture,
        "two",
        &owner,
        "run-api-cli/two",
        later(3600),
        None,
    )
    .await?;
    insert_session(
        &fixture,
        "three",
        &other,
        "run-api-cli/three",
        later(3600),
        None,
    )
    .await?;
    insert_session(
        &fixture,
        "expired",
        &owner,
        "run-api-cli/expired",
        later(-1),
        None,
    )
    .await?;
    insert_session(
        &fixture,
        "revoked",
        &owner,
        "run-api-cli/revoked",
        later(3600),
        Some(now()),
    )
    .await?;

    let sessions = listed(store.active_sessions(&owner.identity, now()).await);
    assert_eq!(sessions.len(), 2);
    assert!(sessions.iter().all(|session| session.login == "dev"));
    let mut agents: Vec<_> = sessions
        .iter()
        .map(|session| session.user_agent.as_str())
        .collect();
    agents.sort_unstable();
    assert_eq!(agents, ["run-api-cli/one", "run-api-cli/two"]);
    assert_eq!(
        listed(store.active_sessions(&other.identity, now()).await).len(),
        1
    );
    fixture.drop().await
}

#[tokio::test]
async fn revoke_is_scoped_to_the_owner_and_idempotent() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("https://github.com", "dev", "dev");
    let foreign = principal("https://github.com", "foreign", "foreign");
    let id = insert_session(
        &fixture,
        "one",
        &owner,
        "run-api-cli/one",
        later(3600),
        None,
    )
    .await?;

    assert!(!revoked(store.revoke(&foreign.identity, id, now()).await));
    assert_eq!(
        listed(store.active_sessions(&owner.identity, now()).await).len(),
        1
    );
    assert!(revoked(store.revoke(&owner.identity, id, now()).await));
    assert!(listed(store.active_sessions(&owner.identity, now()).await).is_empty());
    assert!(!revoked(store.revoke(&owner.identity, id, now()).await));
    assert!(!revoked(
        store.revoke(&owner.identity, Uuid::new_v4(), now()).await
    ));
    fixture.drop().await
}

#[tokio::test]
async fn revoked_and_expired_tokens_do_not_authenticate_with_any_user_agent() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("https://github.com", "dev", "dev");
    let revoked_id = insert_session(
        &fixture,
        "revoked",
        &owner,
        "run-api-cli/one",
        later(3600),
        None,
    )
    .await?;
    insert_session(
        &fixture,
        "expired",
        &owner,
        "run-api-cli/expired",
        later(-1),
        None,
    )
    .await?;
    assert!(revoked(
        store.revoke(&owner.identity, revoked_id, now()).await
    ));

    for user_agent in ["run-api-cli/one", "run-api-cli/other", "browser"] {
        let revoked = store
            .authenticate_cli("revoked", user_agent, now(), &owner)
            .await;
        assert!(matches!(revoked, Err(AuthError::Revoked)));
        let expired = store
            .authenticate_cli("expired", user_agent, now(), &owner)
            .await;
        assert!(matches!(expired, Err(AuthError::Expired)));
    }
    fixture.drop().await
}

#[tokio::test]
async fn repeated_authentication_updates_last_seen_without_duplicating() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("https://github.com", "dev", "dev");
    insert_session(
        &fixture,
        "one",
        &owner,
        "run-api-cli/one",
        later(3600),
        None,
    )
    .await?;
    authenticated(
        store
            .authenticate_cli("one", "run-api-cli/one", now(), &owner)
            .await,
    );
    authenticated(
        store
            .authenticate_cli("one", "run-api-cli/two", later(60), &owner)
            .await,
    );
    let sessions = listed(store.active_sessions(&owner.identity, now()).await);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].last_seen_at, later(60));
    assert_eq!(sessions[0].created_at, now());
    fixture.drop().await
}

#[tokio::test]
async fn only_a_one_way_hash_of_the_token_is_stored() -> TestResult {
    let fixture = fixture!();
    let owner = principal("https://github.com", "dev", "dev");
    insert_session(
        &fixture,
        TOKEN,
        &owner,
        "run-api-cli/one",
        later(3600),
        None,
    )
    .await?;
    let stored: Vec<u8> = sqlx::query_scalar(
        "SELECT token_hash FROM scarlett_auth_sessions WHERE user_agent = 'run-api-cli/one'",
    )
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(stored, Sha256::digest(TOKEN.as_bytes()).as_slice());
    assert_ne!(stored, TOKEN.as_bytes());
    fixture.drop().await
}

#[tokio::test]
async fn unavailable_store_reports_typed_errors() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("https://github.com", "dev", "dev");
    fixture.pool.close().await;
    let listed = store.active_sessions(&owner.identity, now()).await;
    assert!(matches!(listed, Err(SessionStoreError::Unavailable)));
    let revoked = store.revoke(&owner.identity, Uuid::new_v4(), now()).await;
    assert!(matches!(revoked, Err(SessionStoreError::Unavailable)));
    let authenticated = store
        .authenticate_cli(TOKEN, "run-api-cli/one", now(), &owner)
        .await;
    assert!(matches!(authenticated, Err(AuthError::Store)));
    fixture.drop().await
}
