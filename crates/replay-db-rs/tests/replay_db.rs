use std::error::Error;
use std::net::TcpStream;
use std::path::{Path, PathBuf};

use replay_db_rs::{ReplayDb, ReplayDbError, ToolPaths};
use sqlx::{PgPool, Row};
use tokio::sync::Mutex;

const CYCLE_SCHEMA: &str = "CREATE TABLE replay_events (id bigint PRIMARY KEY, note text NOT NULL); INSERT INTO replay_events (id, note) VALUES (1, 'cycle-a'), (2, 'cycle-b');";

const TABLE_SCHEMA: &str =
    "CREATE TABLE replay_events (id bigint PRIMARY KEY, note text NOT NULL);";

static LIVE_LOCK: Mutex<()> = Mutex::const_new(());

async fn note_count(pool: &PgPool, note: &str) -> Result<i64, Box<dyn Error>> {
    let count: i64 = sqlx::query("SELECT count(*) FROM replay_events WHERE note = $1")
        .bind(note)
        .fetch_one(pool)
        .await?
        .get(0);
    Ok(count)
}

#[tokio::test]
async fn start_apply_query_stop_cycle() -> Result<(), Box<dyn Error>> {
    let _live = LIVE_LOCK.lock().await;
    let tools = ToolPaths::from_path()?;
    let db = ReplayDb::start(tools).await?;
    let port = db.port();
    let root = db
        .data_dir()
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    assert!(root.is_dir());
    assert!(db.data_dir().starts_with(&root));
    assert!(db.socket_dir().starts_with(&root));
    assert!(db.url().contains(&format!(":{port}/")));

    db.apply(CYCLE_SCHEMA).await?;

    let pool = PgPool::connect(&db.url()).await?;
    assert_eq!(note_count(&pool, "cycle-a").await?, 1);
    assert_eq!(note_count(&pool, "cycle-b").await?, 1);
    let trimmed: String = sqlx::query_scalar(r"SELECT btrim(U&'\00A0caf\00E9\00A0', U&'\00A0')")
        .fetch_one(&pool)
        .await?;
    assert_eq!(trimmed, "café");
    pool.close().await;

    let psql = tokio::process::Command::new("psql")
        .args([
            "-X",
            "-h",
            "127.0.0.1",
            "-p",
            &port.to_string(),
            "-U",
            "factory",
            "-d",
            "postgres",
            "-tAc",
            "SELECT count(*) FROM replay_events",
        ])
        .output()
        .await?;
    assert!(psql.status.success());
    assert_eq!(String::from_utf8_lossy(&psql.stdout).trim(), "2");

    db.stop().await?;

    let listener = TcpStream::connect(format!("127.0.0.1:{port}"));
    assert!(listener.is_err());
    assert!(!root.exists());
    Ok(())
}

#[tokio::test]
async fn drop_without_explicit_stop_stops_the_postmaster() -> Result<(), Box<dyn Error>> {
    let _live = LIVE_LOCK.lock().await;
    let tools = ToolPaths::from_path()?;
    let db = ReplayDb::start(tools).await?;
    let port = db.port();
    drop(db);
    assert!(TcpStream::connect(format!("127.0.0.1:{port}")).is_err());
    Ok(())
}

#[tokio::test]
async fn two_live_instances_isolate_ports_and_data() -> Result<(), Box<dyn Error>> {
    let _live = LIVE_LOCK.lock().await;
    let tools = ToolPaths::from_path()?;
    let first = ReplayDb::start(tools.clone()).await?;
    let second = ReplayDb::start(tools).await?;
    assert_ne!(first.port(), second.port());
    assert_ne!(first.url(), second.url());

    first.apply(TABLE_SCHEMA).await?;
    second.apply(TABLE_SCHEMA).await?;
    first
        .apply("INSERT INTO replay_events (id, note) VALUES (1, 'instance-first');")
        .await?;
    second
        .apply("INSERT INTO replay_events (id, note) VALUES (1, 'instance-second');")
        .await?;

    let first_pool = PgPool::connect(&first.url()).await?;
    let second_pool = PgPool::connect(&second.url()).await?;
    assert_eq!(note_count(&first_pool, "instance-first").await?, 1);
    assert_eq!(note_count(&first_pool, "instance-second").await?, 0);
    assert_eq!(note_count(&second_pool, "instance-second").await?, 1);
    assert_eq!(note_count(&second_pool, "instance-first").await?, 0);
    first_pool.close().await;
    second_pool.close().await;

    let first_port = first.port();
    let second_port = second.port();
    first.stop().await?;
    second.stop().await?;

    let first_listener = TcpStream::connect(format!("127.0.0.1:{first_port}"));
    let second_listener = TcpStream::connect(format!("127.0.0.1:{second_port}"));
    assert!(first_listener.is_err());
    assert!(second_listener.is_err());
    Ok(())
}

#[tokio::test]
async fn missing_tool_paths_fail_closed() -> Result<(), Box<dyn Error>> {
    let missing = ToolPaths::new(
        "/nonexistent/replay-db-initdb",
        "/nonexistent/replay-db-pg_ctl",
    );
    let result = ReplayDb::start(missing).await;
    assert!(matches!(
        result,
        Err(ReplayDbError::ToolMissing { tool: "initdb", .. })
    ));

    let mut tools = ToolPaths::from_path()?;
    tools.pg_ctl = PathBuf::from("/nonexistent/replay-db-pg_ctl");
    let result = ReplayDb::start(tools).await;
    assert!(matches!(
        result,
        Err(ReplayDbError::ToolMissing { tool: "pg_ctl", .. })
    ));
    Ok(())
}
