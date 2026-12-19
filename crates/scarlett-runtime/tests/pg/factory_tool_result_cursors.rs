use std::{error::Error, net::IpAddr, str::FromStr};

use scarlett_runtime::pg::factory_tool_result_cursors::{
    ToolResultCursor, ToolResultCursorKey, advance_tool_result_cursor, get_tool_result_cursor,
};
use serde::Deserialize;
use sqlx::{PgPool, postgres::PgConnectOptions};

const FIXTURE: &str = include_str!("parity/factory-tool-result-cursors.json");
const SCHEMA: &str = include_str!("../../../../migrations/whole-schema-mastra.sql");
const CURSOR_TABLE: &str = "CREATE TABLE IF NOT EXISTS factory_tool_result_cursors";

type TestResult = Result<(), Box<dyn Error>>;

#[derive(Deserialize)]
struct Fixture {
    steps: Vec<Step>,
    expected: Vec<Option<[i64; 2]>>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Step {
    Get { key: [String; 3] },
    Advance { key: [String; 3], at: [i64; 2] },
}

fn cursor_key([org_id, factory_project_id, binding_id]: &[String; 3]) -> ToolResultCursorKey<'_> {
    ToolResultCursorKey {
        org_id,
        factory_project_id,
        binding_id,
    }
}

async fn replay(pool: &PgPool) -> TestResult {
    let (_, rest) = SCHEMA
        .split_once(CURSOR_TABLE)
        .ok_or("missing cursor table")?;
    let (columns, _) = rest.split_once(';').ok_or("unterminated cursor table")?;
    sqlx::query(&format!("{CURSOR_TABLE}{columns}"))
        .execute(pool)
        .await?;
    let fixture: Fixture = serde_json::from_str(FIXTURE)?;
    let mut seen = Vec::new();
    for step in &fixture.steps {
        match step {
            Step::Get { key } => seen.push(
                get_tool_result_cursor(pool, cursor_key(key))
                    .await?
                    .map(|cursor| [cursor.last_message_created_at_ms, cursor.updated_at_ms]),
            ),
            Step::Advance { key, at } => {
                advance_tool_result_cursor(
                    pool,
                    cursor_key(key),
                    ToolResultCursor {
                        last_message_created_at_ms: at[0],
                        updated_at_ms: at[1],
                    },
                )
                .await?;
            }
        }
    }
    assert_eq!(seen, fixture.expected);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn tool_result_cursors_match_pinned_work_items_storage() -> TestResult {
    let options = PgConnectOptions::from_str(&std::env::var("SCARLETT_PG_TEST_URL")?)?;
    let host = options.get_host();
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes")
        || !(host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
    {
        return Err("cursor replay requires a disposable local PostgreSQL database".into());
    }
    let schema = format!("factory_tool_result_cursors_{}", std::process::id());
    let admin = PgPool::connect_with(options.clone()).await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    let result =
        match PgPool::connect_with(options.options([("search_path", schema.as_str())])).await {
            Ok(pool) => {
                let result = replay(&pool).await;
                pool.close().await;
                result
            }
            Err(error) => Err(error.into()),
        };
    let cleanup = sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await;
    admin.close().await;
    result?;
    cleanup?;
    Ok(())
}
