//! Finds rows that an earlier server wrote to the `scarlett` schema by mistake.
//!
//! Before connections pinned `search_path`, a database role named `scarlett` made unqualified
//! table names resolve to that schema from the second start on. Empty copies are harmless and
//! stay where they are. Copies with rows hold work that the public tables lack.

use sqlx::PgConnection;

use super::StartupSchemaError;

/// Startup itself filled these copies, so their rows are not work.
const BOOKKEEPING: [&str; 2] = ["intake_data_migrations", "factory_work_item_split_state"];

pub(super) async fn check(connection: &mut PgConnection) -> Result<(), StartupSchemaError> {
    let copies: Vec<String> = sqlx::query_scalar(
        "SELECT 'scarlett.' || quote_ident(s.relname) FROM pg_class s
         JOIN pg_namespace n ON n.oid = s.relnamespace
         WHERE n.nspname = 'scarlett' AND s.relkind IN ('r', 'p') AND s.relname <> ALL($1::text[])
           AND (s.relname LIKE 'scarlett\\_%' OR s.relname LIKE 'mastra\\_%'
                OR EXISTS (SELECT 1 FROM pg_class p
                           WHERE p.relnamespace = 'public'::regnamespace
                             AND p.relkind IN ('r', 'p') AND p.relname = s.relname))
         ORDER BY s.relname",
    )
    .bind(BOOKKEEPING.as_slice())
    .fetch_all(&mut *connection)
    .await?;
    let mut populated = Vec::new();
    for table in copies {
        let has_rows: bool =
            sqlx::query_scalar(&format!("SELECT EXISTS (SELECT 1 FROM {table})"))
                .fetch_one(&mut *connection)
                .await?;
        if has_rows {
            populated.push(table);
        }
    }
    if populated.is_empty() {
        return Ok(());
    }
    Err(StartupSchemaError::ShadowTablesPopulated {
        tables: populated.join(", "),
    })
}
