use std::{error::Error, net::IpAddr, str::FromStr};

use scarlett_runtime::pg::factory_tool_result_cursors::{
    ToolResultCursor, ToolResultCursorKey, advance_tool_result_cursor, get_tool_result_cursor,
};
use serde::Deserialize;
use sqlx::{PgPool, postgres::PgConnectOptions};

const FIXTURE: &str = include_str!("parity/factory-tool-result-cursors.json");
const SCHEMA: &str = include_str!("../../../../migrations/whole-schema-scarlett.sql");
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
    concurrent_stale_advance_does_not_regress(pool).await?;
    Ok(())
}

async fn concurrent_stale_advance_does_not_regress(pool: &PgPool) -> TestResult {
    let key = ToolResultCursorKey {
        org_id: "org-concurrent",
        factory_project_id: "project-concurrent",
        binding_id: "binding-concurrent",
    };
    let cursor_at = |last_message_created_at_ms, updated_at_ms| ToolResultCursor {
        last_message_created_at_ms,
        updated_at_ms,
    };
    let original = cursor_at(100, 1_000);
    let stale = cursor_at(200, 2_000);
    let newest = cursor_at(300, 3_000);
    advance_tool_result_cursor(pool, key, original).await?;

    let mut blocker = pool.begin().await?;
    let blocker_pid = sqlx::query_scalar::<_, i32>(
        "SELECT pg_backend_pid() FROM factory_tool_result_cursors
         WHERE binding_id = $1 FOR UPDATE",
    )
    .bind(key.binding_id)
    .fetch_one(&mut *blocker)
    .await?;

    let stale_pool = pool.clone();
    let stale_advance =
        tokio::spawn(async move { advance_tool_result_cursor(&stale_pool, key, stale).await });
    let waiting = wait_for_blocked_cursor_advance(pool, blocker_pid).await;
    if let Err(error) = waiting {
        blocker.rollback().await?;
        stale_advance.await??;
        return Err(error);
    }

    sqlx::query(
        "UPDATE factory_tool_result_cursors
         SET last_message_created_at = to_timestamp($2::float8 / 1000),
             updated_at = to_timestamp($3::float8 / 1000)
         WHERE binding_id = $1",
    )
    .bind(key.binding_id)
    .bind(newest.last_message_created_at_ms as f64)
    .bind(newest.updated_at_ms as f64)
    .execute(&mut *blocker)
    .await?;
    blocker.commit().await?;
    stale_advance.await??;

    let actual = get_tool_result_cursor(pool, key)
        .await?
        .map(|cursor| [cursor.last_message_created_at_ms, cursor.updated_at_ms]);
    assert_eq!(
        actual,
        Some([newest.last_message_created_at_ms, newest.updated_at_ms,])
    );
    Ok(())
}

async fn wait_for_blocked_cursor_advance(pool: &PgPool, blocker_pid: i32) -> TestResult {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let waiting = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                SELECT 1 FROM pg_stat_activity
                WHERE datname = current_database()
                  AND wait_event_type = 'Lock'
                  AND query LIKE 'INSERT INTO factory_tool_result_cursors%'
                  AND $1 = ANY(pg_blocking_pids(pid))
            )",
        )
        .bind(blocker_pid)
        .fetch_one(pool)
        .await?;
        if waiting {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("stale cursor advance did not block on the cursor row".into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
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
