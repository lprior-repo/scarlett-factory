//! Proves the shared Work card column writers (`factory_work_item_rows`) against a disposable
//! PostgreSQL cluster built from the shipped fresh-create DDL (`parity/whole-schema-*.sql` via
//! `factory-fresh-schema/sources.rs`).
//!
//! Runs only when `SCARLETT_PG_WORK_ROWS_DISPOSABLE=yes` and `SCARLETT_PG_WORK_ROWS_TEST_URL`
//! names a Unix-socket URL (`?host=<dir>`). The lab script (`parity/factory-work-item-rows-pg.sh`)
//! starts that cluster under `bwrap --unshare-net`, so TCP is unreachable and no live service is
//! touched.
//!
//! All scenarios share one database, so they run in sequence in one test: the shipped DDL is
//! applied once, and each scenario starts from empty card tables.

#[allow(dead_code)]
#[path = "../../parity/factory-fresh-schema/sources.rs"]
mod sources;

use std::error::Error;

use chrono::{DateTime, SubsecRound as _, Utc};
use mastra_pg::factory_work_item_rows::{BoardItemRow, WorkItemRow, insert_board_item, insert_work_item};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row, postgres::PgPoolOptions, types::Json};

type TestResult = Result<(), Box<dyn Error>>;

const ORG: &str = "org-1";
const PROJECT: &str = "proj-1";
const BOARD_ID: &str = "00000000-0000-4000-8000-0000000000aa";
const EXPECTED_STATEMENTS: usize = 271;

fn gated_url() -> Result<String, Box<dyn Error>> {
    if std::env::var("SCARLETT_PG_WORK_ROWS_DISPOSABLE").as_deref() != Ok("yes") {
        return Err("set SCARLETT_PG_WORK_ROWS_DISPOSABLE=yes for the disposable cluster".into());
    }
    let url = std::env::var("SCARLETT_PG_WORK_ROWS_TEST_URL")?;
    if !url.contains("?host=/") || url.contains(":54339") {
        return Err("refusing a non-socket or live-lab PostgreSQL URL".into());
    }
    Ok(url)
}

/// Applies the shipped fresh-create DDL in one transaction, as `ensure_public_schema` does for an
/// empty cluster.
async fn create_shipped_schema(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    let statements = sources::statements();
    if statements.len() != EXPECTED_STATEMENTS {
        return Err(format!("schema has {} statements", statements.len()).into());
    }
    let mut tx = pool.begin().await?;
    for statement in statements {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Empties the two card tables so each scenario starts from zero rows.
async fn reset_cards(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    sqlx::query("TRUNCATE factory_board_items, factory_work_items CASCADE").execute(pool).await?;
    Ok(())
}

fn now() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(3)
}

fn sessions() -> Map<String, Value> {
    let mut sessions = Map::new();
    sessions.insert("s-1".into(), json!({"status": "idle", "n": 2}));
    sessions
}

fn metadata() -> Map<String, Value> {
    let mut metadata = Map::new();
    metadata.insert("cardNumber".into(), json!(7));
    metadata.insert("nested".into(), json!({"a": [1, "two", null]}));
    metadata
}

/// Writes one Work card (work row plus board row) on `conn`, as `file_once` does.
async fn write_card(
    conn: &mut sqlx::PgConnection,
    title: Option<&str>,
    board_metadata: Option<Map<String, Value>>,
) -> Result<String, sqlx::Error> {
    let at = now();
    let work_id = insert_work_item(
        conn,
        &WorkItemRow {
            org_id: ORG,
            factory_project_id: PROJECT,
            title,
            description: Some("the description"),
            created_at: at,
            updated_at: at,
        },
    )
    .await?;
    insert_board_item(
        conn,
        &BoardItemRow {
            id: BOARD_ID,
            org_id: ORG,
            factory_project_id: PROJECT,
            work_item_id: &work_id,
            board: "work",
            parent_board_item_id: None,
            stages: json!(["intake"]),
            stage_history: json!([{"stage": "intake", "by": "user-1"}]),
            sessions: sessions(),
            metadata: board_metadata,
            revision: 1,
            created_by: "user-1",
            created_at: at,
            updated_at: at,
        },
    )
    .await?;
    Ok(work_id)
}

async fn row_counts(pool: &PgPool) -> Result<(i64, i64), Box<dyn Error>> {
    let work: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_work_items").fetch_one(pool).await?;
    let board: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_board_items").fetch_one(pool).await?;
    Ok((work, board))
}

async fn committed_card_round_trips(pool: &PgPool) -> TestResult {
    reset_cards(pool).await?;
    let mut tx = pool.begin().await?;
    let work_id = write_card(&mut tx, Some("The title"), Some(metadata())).await?;
    tx.commit().await?;

    let work = sqlx::query(
        "SELECT id::text AS id, title, description, revision FROM factory_work_items WHERE id::text = $1",
    )
    .bind(&work_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(work.try_get::<String, _>("title")?, "The title");
    assert_eq!(work.try_get::<Option<String>, _>("description")?.as_deref(), Some("the description"));
    assert_eq!(work.try_get::<i32, _>("revision")?, 1);

    let board = sqlx::query(
        "SELECT work_item_id, board, parent_board_item_id, stages, stage_history, sessions, metadata, \
           revision, created_by, changed_at IS NOT NULL AS has_changed \
         FROM factory_board_items WHERE id::text = $1",
    )
    .bind(BOARD_ID)
    .fetch_one(pool)
    .await?;
    assert_eq!(board.try_get::<String, _>("work_item_id")?, work_id);
    assert_eq!(board.try_get::<String, _>("board")?, "work");
    assert_eq!(board.try_get::<Option<String>, _>("parent_board_item_id")?, None);
    assert_eq!(board.try_get::<Json<Value>, _>("stages")?.0, json!(["intake"]));
    assert_eq!(
        board.try_get::<Json<Value>, _>("stage_history")?.0,
        json!([{"stage": "intake", "by": "user-1"}])
    );
    assert_eq!(board.try_get::<Json<Value>, _>("sessions")?.0, Value::Object(sessions()));
    assert_eq!(board.try_get::<Json<Value>, _>("metadata")?.0, Value::Object(metadata()));
    assert_eq!(board.try_get::<i32, _>("revision")?, 1);
    assert_eq!(board.try_get::<String, _>("created_by")?, "user-1");
    assert!(board.try_get::<bool, _>("has_changed")?);
    Ok(())
}

async fn absent_board_metadata_is_sql_null(pool: &PgPool) -> TestResult {
    reset_cards(pool).await?;
    let mut tx = pool.begin().await?;
    write_card(&mut tx, Some("No metadata"), None).await?;
    tx.commit().await?;

    let is_null: bool = sqlx::query_scalar("SELECT metadata IS NULL FROM factory_board_items WHERE id::text = $1")
        .bind(BOARD_ID)
        .fetch_one(pool)
        .await?;
    assert!(is_null, "absent metadata must be SQL NULL, as the shipped insert wrote it");
    Ok(())
}

async fn rolled_back_card_leaves_no_rows(pool: &PgPool) -> TestResult {
    reset_cards(pool).await?;
    let mut tx = pool.begin().await?;
    write_card(&mut tx, Some("Rolled back"), Some(metadata())).await?;
    tx.rollback().await?;

    assert_eq!(row_counts(pool).await?, (0, 0), "a rolled-back card must write neither row");
    Ok(())
}

async fn null_title_fails_and_writes_nothing(pool: &PgPool) -> TestResult {
    reset_cards(pool).await?;
    let mut tx = pool.begin().await?;
    let result = write_card(&mut tx, None, Some(metadata())).await;
    assert!(result.is_err(), "title is NOT NULL: the work insert must fail as it did before");
    tx.rollback().await?;

    assert_eq!(row_counts(pool).await?, (0, 0));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn work_card_rows_match_shipped_schema() -> TestResult {
    let url = gated_url()?;
    let pool = PgPoolOptions::new().max_connections(2).connect(&url).await?;
    create_shipped_schema(&pool).await?;

    committed_card_round_trips(&pool).await?;
    absent_board_metadata_is_sql_null(&pool).await?;
    rolled_back_card_leaves_no_rows(&pool).await?;
    null_title_fails_and_writes_nothing(&pool).await?;
    Ok(())
}
