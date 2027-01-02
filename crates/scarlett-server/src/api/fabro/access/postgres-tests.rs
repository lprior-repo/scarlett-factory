use std::error::Error;

use sha2::Digest as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use uuid::Uuid;

use super::super::AuthMethod;
use super::*;

const TOKEN: &str = concat!(
    "fabro_dev_",
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
);

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

struct Fixture {
    pool: PgPool,
    schema: String,
}

impl Fixture {
    async fn new() -> Result<Self, Box<dyn Error>> {
        let url = std::env::var("DATABASE_URL").map_err(|_| {
            "DATABASE_URL is required; run this test through the disposable PostgreSQL lab"
        })?;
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
            "../../../../../migrations/0450-fabro-auth-sessions.sql"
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
    now().checked_add(jiff::Span::new().seconds(seconds))
        .unwrap_or_else(|error| panic!("{error}"))
}

fn principal(issuer: &str, subject: &str, login: &str) -> AccessPrincipal {
    AccessPrincipal {
        identity: AccessIdentity::new(issuer, subject),
        login: login.to_owned(),
        auth_method: AuthMethod::DevToken,
        name: String::new(),
        email: String::new(),
        avatar_url: String::new(),
        user_url: String::new(),
    }
}

macro_rules! fixture {
    () => {
        Fixture::new().await?
    };
}

#[tokio::test]
async fn lists_only_the_calling_principals_active_sessions() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("fabro:dev", "dev", "dev");
    let other = principal("fabro:dev", "other", "other");
    store
        .authenticate_cli(TOKEN, "fabro-cli/one", now(), later(3600), &owner)
        .await?;
    store
        .authenticate_cli(TOKEN, "fabro-cli/two", now(), later(3600), &owner)
        .await?;
    store
        .authenticate_cli(TOKEN, "fabro-cli/three", now(), later(3600), &other)
        .await?;
    store
        .authenticate_cli(TOKEN, "fabro-cli/expired", now(), later(-1), &owner)
        .await?;

    let sessions = store.active_sessions(&owner.identity, now()).await?;
    assert_eq!(sessions.len(), 2);
    assert!(sessions.iter().all(|session| session.login == "dev"));
    let mut agents: Vec<_> = sessions
        .iter()
        .map(|session| session.user_agent.as_str())
        .collect();
    agents.sort_unstable();
    assert_eq!(agents, ["fabro-cli/one", "fabro-cli/two"]);

    let other_sessions = store.active_sessions(&other.identity, now()).await?;
    assert_eq!(other_sessions.len(), 1);
    assert_eq!(other_sessions[0].user_agent, "fabro-cli/three");
    fixture.drop().await
}

#[tokio::test]
async fn revoke_is_scoped_to_the_owner_and_idempotent() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("fabro:dev", "dev", "dev");
    let foreign = principal("fabro:dev", "foreign", "foreign");
    store
        .authenticate_cli(TOKEN, "fabro-cli/one", now(), later(3600), &owner)
        .await?;
    let sessions = store.active_sessions(&owner.identity, now()).await?;
    let id = sessions[0].id;

    assert!(!store.revoke(&foreign.identity, id, now()).await?);
    assert_eq!(store.active_sessions(&owner.identity, now()).await?.len(), 1);

    assert!(store.revoke(&owner.identity, id, now()).await?);
    assert!(store.active_sessions(&owner.identity, now()).await?.is_empty());
    assert!(!store.revoke(&owner.identity, id, now()).await?);
    assert!(!store.revoke(&owner.identity, Uuid::new_v4(), now()).await?);
    fixture.drop().await
}

#[tokio::test]
async fn revoked_and_expired_tokens_do_not_authenticate() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("fabro:dev", "dev", "dev");
    store
        .authenticate_cli(TOKEN, "fabro-cli/one", now(), later(3600), &owner)
        .await?;
    let id = store.active_sessions(&owner.identity, now()).await?[0].id;
    assert!(store.revoke(&owner.identity, id, now()).await?);
    let revoked = store
        .authenticate_cli(TOKEN, "fabro-cli/one", now(), later(3600), &owner)
        .await;
    assert!(matches!(revoked, Err(AuthError::Revoked)));

    store
        .authenticate_cli(TOKEN, "fabro-cli/expired", now(), later(-1), &owner)
        .await?;
    let expired = store
        .authenticate_cli(TOKEN, "fabro-cli/expired", now(), later(3600), &owner)
        .await;
    assert!(matches!(expired, Err(AuthError::Expired)));
    fixture.drop().await
}

#[tokio::test]
async fn repeated_authentication_updates_last_seen_without_duplicating() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("fabro:dev", "dev", "dev");
    store
        .authenticate_cli(TOKEN, "fabro-cli/one", now(), later(3600), &owner)
        .await?;
    store
        .authenticate_cli(TOKEN, "fabro-cli/one", later(60), later(3600), &owner)
        .await?;
    let sessions = store.active_sessions(&owner.identity, now()).await?;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].last_seen_at, later(60));
    assert_eq!(sessions[0].created_at, now());
    fixture.drop().await
}

#[tokio::test]
async fn only_a_one_way_hash_of_the_token_is_stored() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("fabro:dev", "dev", "dev");
    store
        .authenticate_cli(TOKEN, "fabro-cli/one", now(), later(3600), &owner)
        .await?;
    let stored: Vec<u8> = sqlx::query_scalar(
        "SELECT token_hash FROM fabro_auth_sessions WHERE user_agent = 'fabro-cli/one'",
    )
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(stored, Sha256::digest(TOKEN.as_bytes()).as_slice());
    assert_ne!(stored, TOKEN.as_bytes());
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'fabro_auth_sessions'",
    )
    .fetch_all(&fixture.pool)
    .await?;
    assert!(!columns.iter().any(|column| column.contains("token") && column != "token_hash"));
    fixture.drop().await
}

#[tokio::test]
async fn unavailable_store_reports_typed_errors() -> TestResult {
    let fixture = fixture!();
    let store = fixture.store();
    let owner = principal("fabro:dev", "dev", "dev");
    fixture.pool.close().await;
    let listed = store.active_sessions(&owner.identity, now()).await;
    assert!(matches!(listed, Err(SessionStoreError::Unavailable)));
    let revoked = store.revoke(&owner.identity, Uuid::new_v4(), now()).await;
    assert!(matches!(revoked, Err(SessionStoreError::Unavailable)));
    let authenticated = store
        .authenticate_cli(TOKEN, "fabro-cli/one", now(), later(3600), &owner)
        .await;
    assert!(matches!(authenticated, Err(AuthError::Store)));
    fixture.drop().await
}
