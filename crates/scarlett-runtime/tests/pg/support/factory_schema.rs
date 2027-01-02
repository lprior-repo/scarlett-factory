use std::{
    error::Error,
    future::Future,
    io,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use sqlx::{PgPool, postgres::PgPoolOptions};

static NEXT_SCHEMA: AtomicU64 = AtomicU64::new(0);

pub const DDL: &str = "
CREATE TABLE factory_deferred_decisions (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    evaluation_id text NOT NULL,
    work_item_id text,
    source_key text,
    idempotency_key text NOT NULL,
    causal_chain jsonb NOT NULL,
    actor jsonb,
    decision jsonb NOT NULL,
    status text NOT NULL,
    attempts integer NOT NULL,
    claim_generation bigint NOT NULL DEFAULT 0,
    delivery_generation integer DEFAULT 0 NOT NULL,
    failure_occurrence integer DEFAULT 0 NOT NULL,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    last_error text,
    failure_code text,
    approved_at timestamp with time zone,
    approved_by text,
    completed_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
CREATE TABLE factory_pending_starts (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    binding_id text NOT NULL,
    kickoff_key text NOT NULL,
    message text,
    status text NOT NULL,
    attempts integer NOT NULL,
    claim_generation bigint NOT NULL DEFAULT 0,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    failure_code text,
    last_error text,
    work_item_generation bigint,
    observed_parent text,
    attempt_ordinal bigint,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
";

fn validate_disposable_test_url(
    opt_in: Option<&str>,
    url: Option<&str>,
) -> Result<String, Box<dyn Error>> {
    if opt_in != Some("yes") {
        return Err(io::Error::other(
            "SCARLETT_TEST_DISPOSABLE_DB=yes is required to run PostgreSQL dispatch tests",
        )
        .into());
    }
    let url = url.ok_or_else(|| {
        io::Error::other(
            "SCARLETT_PG_TEST_URL must point to a disposable local PostgreSQL database",
        )
    })?;
    let options = url.parse::<sqlx::postgres::PgConnectOptions>()?;
    let host = options.get_host().trim_matches(['[', ']']);
    let is_loopback = host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if !is_loopback {
        return Err(io::Error::other("PostgreSQL dispatch tests require a loopback URL").into());
    }
    Ok(url.to_owned())
}

fn should_fail_closed_missing_pg_url(ci: bool, require_env: bool, feature_enabled: bool) -> bool {
    ci || require_env || feature_enabled
}

pub fn disposable_test_url() -> Result<String, Box<dyn Error>> {
    let opt_in = std::env::var("SCARLETT_TEST_DISPOSABLE_DB").ok();
    let url = std::env::var("SCARLETT_PG_TEST_URL").ok();
    if url.is_none()
        && should_fail_closed_missing_pg_url(
            std::env::var_os("CI").is_some(),
            std::env::var("SCARLETT_REQUIRE_PG_TESTS").as_deref() == Ok("1"),
            cfg!(feature = "require-pg-tests"),
        )
    {
        return Err(io::Error::other(
            "SCARLETT_PG_TEST_URL is required for PostgreSQL tests in CI or required-test mode",
        )
        .into());
    }
    validate_disposable_test_url(opt_in.as_deref(), url.as_deref())
}

async fn report_setup_failure(url: &str, schema: &str, failure: sqlx::Error) -> Box<dyn Error> {
    let cleanup = async {
        let admin = PgPool::connect(url).await?;
        let outcome = sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
            .execute(&admin)
            .await
            .map(|_| ());
        admin.close().await;
        outcome
    }
    .await;
    match cleanup {
        Ok(()) => Box::new(failure),
        Err(cleanup_error) => Box::new(io::Error::other(format!(
            "{failure}; failed to clean up isolated schema: {cleanup_error}"
        ))),
    }
}

pub async fn fresh_factory_pool(label: &str) -> Result<(PgPool, String), Box<dyn Error>> {
    fresh_factory_pool_with_ddl(label, DDL).await
}

async fn fresh_factory_pool_with_ddl(
    label: &str,
    ddl: &str,
) -> Result<(PgPool, String), Box<dyn Error>> {
    fresh_factory_pool_with_schema(factory_schema_name(label)?, ddl).await
}

fn factory_schema_name(label: &str) -> Result<String, Box<dyn Error>> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let label: String = label
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || *character == '_')
        .take(5)
        .collect();
    let label = if label.is_empty() { "test" } else { &label };
    Ok(format!(
        "d_{label}_{}_{now}_{}",
        std::process::id(),
        NEXT_SCHEMA.fetch_add(1, Ordering::Relaxed)
    ))
}

async fn fresh_factory_pool_with_schema(
    schema: String,
    ddl: &str,
) -> Result<(PgPool, String), Box<dyn Error>> {
    let url = disposable_test_url()?;
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;

    let search_path = schema.clone();
    let pool = match PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |conn, _meta| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await
    {
        Ok(pool) => pool,
        Err(error) => return Err(report_setup_failure(&url, &schema, error).await),
    };
    let setup = async {
        sqlx::raw_sql(ddl).execute(&pool).await?;
        sqlx::raw_sql(include_str!("dispatch_capacity_schema.sql")).execute(&pool).await?;
        sqlx::raw_sql(include_str!("../../../../../migrations/0567-planning-deferrals.sql")).execute(&pool).await?;
        Ok::<_, sqlx::Error>(())
    };
    if let Err(error) = setup.await {
        pool.close().await;
        return Err(report_setup_failure(&url, &schema, error).await);
    }
    Ok((pool, schema))
}

pub async fn drop_factory_schema(pool: PgPool, schema: &str) -> Result<(), Box<dyn Error>> {
    pool.close().await;
    if schema.len() > 63
        || !schema.starts_with("d_")
        || schema.is_empty()
        || !schema
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return Err(io::Error::other("invalid isolated PostgreSQL schema name").into());
    }
    let url = disposable_test_url()?;
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await?;
    admin.close().await;
    Ok(())
}

pub async fn with_factory_pool<F, Fut>(label: &str, body: F) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(PgPool, String) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error>>>,
{
    with_factory_pool_ddl(label, DDL, body).await
}

pub async fn with_factory_pool_ddl<F, Fut>(
    label: &str,
    ddl: &str,
    body: F,
) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(PgPool, String) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error>>>,
{
    let (pool, schema) = fresh_factory_pool_with_ddl(label, ddl).await?;
    let body_result = body(pool.clone(), schema.clone()).await;
    let cleanup_result = drop_factory_schema(pool, &schema).await;
    match (body_result, cleanup_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(body_error), Ok(())) => Err(body_error),
        (Ok(()), Err(cleanup_error)) => Err(cleanup_error),
        (Err(body_error), Err(cleanup_error)) => Err(io::Error::other(format!(
            "{body_error}; failed to clean up isolated schema: {cleanup_error}"
        ))
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{should_fail_closed_missing_pg_url, validate_disposable_test_url};
    use sqlx::PgPool;
    use std::io;

    #[test]
    fn missing_url_fails_closed_in_ci_or_required_modes() {
        assert!(!should_fail_closed_missing_pg_url(false, false, false));
        assert!(should_fail_closed_missing_pg_url(true, false, false));
        assert!(should_fail_closed_missing_pg_url(false, true, false));
        assert!(should_fail_closed_missing_pg_url(false, false, true));
    }

    #[test]
    fn disposable_gate_requires_exact_opt_in_before_url_validation() {
        assert!(validate_disposable_test_url(None, None).is_err());
        assert!(validate_disposable_test_url(Some("no"), None).is_err());
        assert!(validate_disposable_test_url(Some("YES"), Some("not a PostgreSQL URL")).is_err());
        assert!(validate_disposable_test_url(Some("yes"), None).is_err());
    }

    #[test]
    fn disposable_gate_rejects_remote_hosts_without_connecting() {
        for url in [
            "postgres://localhost.example/db",
            "postgres://192.0.2.10/db",
            "postgres://[2001:db8::1]/db",
        ] {
            assert!(
                validate_disposable_test_url(Some("yes"), Some(url)).is_err(),
                "accepted non-loopback URL {url}"
            );
        }
    }

    #[test]
    fn disposable_gate_accepts_loopback_hosts() {
        for url in [
            "postgres://localhost/db",
            "postgres://127.0.0.1/db",
            "postgres://[::1]/db",
        ] {
            match validate_disposable_test_url(Some("yes"), Some(url)) {
                Ok(accepted) => assert_eq!(accepted, url),
                Err(error) => panic!("loopback URL rejected: {error}"),
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
    async fn setup_failure_drops_isolated_schema() {
        let schema = super::factory_schema_name("setup-failure").expect("unique setup schema name");
        let result = super::fresh_factory_pool_with_schema(schema.clone(), "THIS IS NOT SQL").await;
        assert!(result.is_err());

        let url = super::disposable_test_url().expect("gate already passed for setup");
        let admin = PgPool::connect(&url).await.expect("admin connection");
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $1)")
                .bind(schema)
                .fetch_one(&admin)
                .await
                .expect("schema existence query");
        admin.close().await;
        assert!(!exists, "failed setup should not leave its isolated schema");
    }

    #[tokio::test]
    #[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
    async fn with_factory_pool_drops_schema_when_body_fails() {
        let result = super::with_factory_pool("body-failure", |pool, schema| async move {
            drop(pool);
            Err(io::Error::other(schema).into())
        })
        .await;

        let schema = result.expect_err("factory body must fail").to_string();
        let url = super::disposable_test_url().expect("gate already passed for setup");
        let admin = PgPool::connect(&url).await.expect("admin connection");
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $1)")
                .bind(schema)
                .fetch_one(&admin)
                .await
                .expect("schema existence query");
        admin.close().await;
        assert!(!exists, "schema should be dropped after body failure");
    }
}
