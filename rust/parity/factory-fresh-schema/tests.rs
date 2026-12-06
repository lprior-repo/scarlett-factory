use std::error::Error;

use sqlx::{Connection, PgConnection};

use super::{FRESH_SCHEMA_STATEMENT_COUNT, StartupSchemaOutcome, ensure_public_schema, sources};

#[test]
fn statement_count_and_tables_match_the_pinned_manifest() {
    let statements = sources::statements();
    assert_eq!(statements.len(), FRESH_SCHEMA_STATEMENT_COUNT);

    let mut actual = sources::created_tables();
    let mut expected: Vec<String> = include_str!("../original-tables.txt")
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .map(str::to_owned)
        .collect();
    actual.sort();
    expected.sort();

    assert_eq!(expected.len(), 90);
    assert_eq!(actual.len(), expected.len());
    assert_eq!(actual, expected);
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn applies_schema_to_an_opted_in_empty_disposable_database() -> Result<(), Box<dyn Error>> {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!(
            "ignored: DATABASE_URL is absent; set it to a fresh disposable PostgreSQL database"
        );
        return Ok(());
    };
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
        eprintln!(
            "ignored: set SCARLETT_PARITY_DISPOSABLE_DB=yes to opt in to the disposable database test"
        );
        return Ok(());
    }

    let mut connection = PgConnection::connect(&database_url).await?;
    let existing_tables: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p', 'v', 'm')",
    )
    .fetch_one(&mut connection)
    .await?;
    assert_eq!(
        existing_tables, 0,
        "database must have an empty public schema"
    );

    assert_eq!(
        ensure_public_schema(&mut connection).await?,
        StartupSchemaOutcome::Created
    );
    assert_eq!(
        ensure_public_schema(&mut connection).await?,
        StartupSchemaOutcome::AlreadyPresent
    );

    let actual: Vec<String> = sqlx::query_scalar(
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename",
    )
    .fetch_all(&mut connection)
    .await?;
    let expected: Vec<String> = include_str!("../original-tables.txt")
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .map(str::to_owned)
        .collect();
    assert_eq!(actual, expected);
    Ok(())
}
