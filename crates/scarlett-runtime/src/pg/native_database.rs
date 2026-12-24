use std::str::FromStr;

use sqlx::postgres::PgConnectOptions;

/// Options for every connection to the native database.
///
/// Much of the SQL names its tables without a schema, and they live in `public`. PostgreSQL's
/// default `search_path` looks in a schema named like the role first, so a role named `scarlett`
/// would read and create tables in the `scarlett` events schema instead. A startup option also
/// beats a `search_path` set on the role, on the database or in the URL.
pub fn connect_options(database_url: &str) -> Result<PgConnectOptions, sqlx::Error> {
    Ok(PgConnectOptions::from_str(database_url)?.options([("search_path", "public")]))
}
