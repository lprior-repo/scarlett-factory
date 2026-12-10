use replay_db_rs::{ReplayDb, ToolPaths};
use replay_runner_rs::ReplayError;
use replay_runner_rs::effects::{PgRowStore, RowStore};
use replay_runner_rs::plan::ReplayPlan;
use serde_json::json;

#[tokio::test]
async fn pg_row_store_returns_exact_typed_json() -> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    db.apply(
        "CREATE TABLE receipt (id bigint PRIMARY KEY, note text, score double precision, ok boolean, payload jsonb); \
         INSERT INTO receipt VALUES (7, 'seven', 1.5, true, '{\"nested\":[1,2]}'::jsonb), (8, 'eight', NULL, false, NULL);",
    )
    .await?;
    let plan = ReplayPlan::new(
        String::from("http://127.0.0.1:1"),
        db.url(),
        vec![String::from("true")],
        std::env::temp_dir(),
        String::from("SELECT id, note, score, ok, payload FROM receipt ORDER BY id"),
    )?;
    let rows = PgRowStore.fetch_rows(&plan).await?;
    assert_eq!(
        rows,
        vec![
            json!({"id": 7, "note": "seven", "score": 1.5, "ok": true, "payload": {"nested": [1, 2]}}),
            json!({"id": 8, "note": "eight", "score": null, "ok": false, "payload": null}),
        ]
    );
    db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn pg_row_store_fails_closed_on_unsupported_columns() -> Result<(), Box<dyn std::error::Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    db.apply("CREATE TABLE receipt (at timestamptz); INSERT INTO receipt VALUES (now());")
        .await?;
    let plan = ReplayPlan::new(
        String::from("http://127.0.0.1:1"),
        db.url(),
        vec![String::from("true")],
        std::env::temp_dir(),
        String::from("SELECT at FROM receipt"),
    )?;
    let result = PgRowStore.fetch_rows(&plan).await;
    assert!(
        matches!(result, Err(ReplayError::RowQuery { .. })),
        "{result:?}"
    );
    db.stop().await?;
    Ok(())
}
