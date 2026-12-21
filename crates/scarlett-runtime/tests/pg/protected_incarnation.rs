use std::error::Error;
use std::future::Future;
use std::io;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use scarlett_runtime::pg::agent_turn_admission::ensure_admission_schema;
use scarlett_runtime::pg::protected_incarnation::{
    GuardRefusal, ProtectedIncarnationError, check_protected_incarnation_schema,
    ensure_protected_incarnation_schema,
};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

#[path = "protected_incarnation/downgrade.rs"]
mod downgrade;
#[path = "protected_incarnation/schema_install.rs"]
mod schema_install;

static NEXT_SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

async fn with_scratch<F, Fut>(body: F) -> Result<(), Box<dyn Error + Send + Sync>>
where
    F: FnOnce(PgPool, PgConnectOptions) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error + Send + Sync>>> + 'static,
{
    with_scratch_inner(true, body).await
}

async fn with_scratch_bare<F, Fut>(body: F) -> Result<(), Box<dyn Error + Send + Sync>>
where
    F: FnOnce(PgPool, PgConnectOptions) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error + Send + Sync>>> + 'static,
{
    with_scratch_inner(false, body).await
}

async fn with_scratch_inner<F, Fut>(
    ensure_schema: bool,
    body: F,
) -> Result<(), Box<dyn Error + Send + Sync>>
where
    F: FnOnce(PgPool, PgConnectOptions) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error + Send + Sync>>> + 'static,
{
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return Err(io::Error::other(
            "protected incarnation tests require the disposable PostgreSQL lab: \
             set SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes and SCARLETT_PG_WORKFLOW_TEST_URL",
        )
        .into());
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let name = format!(
        "scratch_incarnation_{}_{nanos}_{}",
        std::process::id(),
        NEXT_SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let url = std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL")?;
    let admin_options = PgConnectOptions::from_str(&url)?.database("postgres");
    let mut admin = PgConnection::connect_with(&admin_options).await?;
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut admin)
        .await?;
    let options = admin_options.database(&name);
    let outcome: Result<(), Box<dyn Error + Send + Sync>> = async {
        sqlx::query(&format!("ALTER DATABASE \"{name}\" SET timezone TO 'UTC'"))
            .execute(&mut admin)
            .await?;
        let pool_result = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options.clone())
            .await;
        match pool_result {
            Ok(pool) => {
                let inner = async {
                    sqlx::raw_sql(include_str!("fixtures/memory_threads_ddl.sql"))
                        .execute(&pool)
                        .await?;
                    sqlx::raw_sql(BASE_CHILDREN_DDL).execute(&pool).await?;
                    ensure_admission_schema(&pool).await?;
                    if ensure_schema {
                        ensure_protected_incarnation_schema(&pool).await?;
                    }
                    let local = tokio::task::LocalSet::new();
                    let task = local.spawn_local(body(pool.clone(), options));
                    match local.run_until(task).await {
                        Ok(body_outcome) => body_outcome,
                        Err(join_err) => Err(io::Error::other(format!(
                            "test body panicked before scratch cleanup: {join_err:?}"
                        ))
                        .into()),
                    }
                }
                .await;
                pool.close().await;
                inner
            }
            Err(source) => Err(source.into()),
        }
    }
    .await;
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
        .execute(&mut admin)
        .await?;
    outcome
}

const BASE_CHILDREN_DDL: &str = r#"
CREATE TABLE public.scarlett_thread_state (
    "threadId" text NOT NULL, type text NOT NULL, value jsonb NOT NULL,
    "createdAt" timestamp NOT NULL DEFAULT now(), "updatedAt" timestamp NOT NULL DEFAULT now(),
    "createdAtZ" timestamptz DEFAULT now(), "updatedAtZ" timestamptz DEFAULT now(),
    PRIMARY KEY ("threadId", type)
);
CREATE TABLE public.memory_messages_384 (id text PRIMARY KEY, metadata jsonb);
CREATE TABLE public.memory_observations_384 (id text PRIMARY KEY, metadata jsonb);
"#;

const INSERT_PARENT: &str = r#"INSERT INTO public.scarlett_threads
    (id, "resourceId", title, "createdAt", "updatedAt") VALUES ($1, $2, '', now(), now())"#;
const INSERT_GRANT: &str = "INSERT INTO public.scarlett_protected_incarnations
    (resource_id, org_id, user_id, profile_revision, created_at)
    VALUES ('resource', 'org', 'user', 42, 0) RETURNING thread_id";
const DISABLE_MINT_REFUSAL: &str = "ALTER TABLE public.scarlett_protected_incarnations
    DISABLE TRIGGER scarlett_protected_incarnation_00_mint_disabled";
const ENABLE_MINT_REFUSAL: &str = "ALTER TABLE public.scarlett_protected_incarnations
    ENABLE ALWAYS TRIGGER scarlett_protected_incarnation_00_mint_disabled";

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

fn refused<T: std::fmt::Debug>(result: Result<T, sqlx::Error>, refusal: GuardRefusal) {
    assert_eq!(
        result.as_ref().err().and_then(GuardRefusal::from_sqlx),
        Some(refusal),
        "{result:?}"
    );
}

fn assert_sqlstate<T: std::fmt::Debug>(result: Result<T, sqlx::Error>, state: &str) {
    assert_eq!(
        result.as_ref().err().and_then(sqlx_code).as_deref(),
        Some(state),
        "{result:?}"
    );
}

fn sqlx_code(error: &sqlx::Error) -> Option<String> {
    match error {
        sqlx::Error::Database(database) => database.code().map(|code| code.into_owned()),
        _ => None,
    }
}
