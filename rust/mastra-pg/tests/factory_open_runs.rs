//! Replays reads and writes captured by executing the installed Factory `OpenRunsStorage`
//! against synthetic low-level storage rows, then checks them against PostgreSQL.
//!
//! Tests require a disposable database over a private Unix socket. Set
//! `SCARLETT_PG_TEST_DISPOSABLE=yes`, `SCARLETT_PG_TEST_SOCKET_DIR` to its
//! absolute socket directory, and the `SCARLETT_PG_TEST_USER` and
//! `SCARLETT_PG_TEST_PASSWORD` credentials. The database name is fixed below.

use std::{
    collections::HashSet,
    error::Error,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use mastra_pg::factory_open_runs::{
    FactoryOpenRun, FactoryOpenRunsError, close, end, get, heartbeat, import_legacy, known,
    list_by_thread, list_running, open, take_over,
};
use serde_json::{Value, json};
use sqlx::{
    PgPool, Row,
    postgres::{PgConnectOptions, PgPoolOptions},
};

const DATABASE: &str = "factory_open_runs_disposable";

static NEXT_SCHEMA_ID: AtomicU64 = AtomicU64::new(0);
const DDL: &str = include_str!("fixtures/factory_open_runs_ddl.sql");
const CORPUS: &str = include_str!("fixtures/factory_open_runs_reads.json");
const WRITE_CORPUS: &str = include_str!("fixtures/factory_open_runs_writes.json");
const RECOVERY_CORPUS: &str = include_str!("fixtures/factory_open_runs_recovery.json");

struct PgFixture {
    pool: PgPool,
    schema: String,
    corpus: Value,
}

impl PgFixture {
    async fn destroy(self) -> Result<(), Box<dyn Error>> {
        let drop_result = sqlx::query(&format!("DROP SCHEMA IF EXISTS {} CASCADE", self.schema))
            .execute(&self.pool)
            .await;
        self.pool.close().await;
        drop_result?;
        Ok(())
    }
}

type TestResult = Result<(), Box<dyn Error>>;

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_known_matches_unique_run_and_import_membership() -> TestResult {
    // Given: run rows in every lifecycle state and legacy-import markers are in the fixture.
    let fixture = prepare_fixture().await?;
    // When: known is called with empty, repeated, imported, closed, and missing IDs.
    let replay = replay_known(&fixture.pool, &fixture.corpus).await;
    // Then: SQL results match the captured JavaScript Set membership.
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_get_distinguishes_missing_open_ended_closed_and_partial_rows() -> TestResult {
    // Given: imported-only, open, ended, closed, and partial-end rows are seeded.
    let fixture = prepare_fixture().await?;
    // When: each kickoff is read independently, including missing and imported-only IDs.
    let replay = replay_get(&fixture.pool, &fixture.corpus).await;
    // Then: row/end presence and nullable camelCase fields match the original adapter.
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_list_keeps_ended_rows_excludes_closed_and_sorts_by_created_then_kickoff()
-> TestResult {
    // Given: the same thread has open, ended, closed, and tie-timestamp rows.
    let fixture = prepare_fixture().await?;
    // When: each captured thread is listed from the ledger.
    let replay = replay_lists(&fixture.pool, &fixture.corpus).await;
    // Then: ended rows remain, closed/other-thread rows do not, and ties use kickoff order.
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_list_running_matches_captured_filter_and_order() -> TestResult {
    // Given: open, ended, closed, partial-end, other-thread, and tied rows are seeded.
    let fixture = prepare_fixture().await?;
    // When: listRunning reads the thread.
    let replay = replay_list_running(&fixture.pool, &fixture.corpus).await;
    // Then: only ended_at-null, closed_at-null rows match the captured result in order.
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_run_writes_match_factory_storage_mutations() -> TestResult {
    // Given: duplicate, owner-guard, first-end, retention-boundary, and failed-prune states are seeded.
    let fixture = prepare_fixture_from(WRITE_CORPUS).await?;
    // When: the PostgreSQL write functions replay the captured storage operations.
    let replay = replay_writes(&fixture.pool, &fixture.corpus).await;
    // Then: results, final rows, and close's prior autocommit survive a prune failure.
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}
#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_takeover_matches_factory_transactions_and_concurrent_cas() -> TestResult {
    let corpus: Value = serde_json::from_str(RECOVERY_CORPUS)?;
    let at = integer_field(&corpus["capture"], "fixedDateEpochMs")?;
    for scenario in scenarios_for(&corpus, "takeOver")? {
        let fixture = prepare_fixture_from(RECOVERY_CORPUS).await?;
        let replay = async {
            sqlx::query(
                "ALTER TABLE \"factory_open_runs\" ADD CONSTRAINT \"reject_resume_role\" \
                 CHECK (\"role\" <> 'reject-resume')",
            )
            .execute(&fixture.pool)
            .await?;
            replay_takeover_case(&fixture.pool, scenario, at).await
        }
        .await;
        let cleanup = fixture.destroy().await;
        replay?;
        cleanup?;
    }

    let fixture = prepare_fixture_from(RECOVERY_CORPUS).await?;
    let replay = replay_takeover_race(&fixture.pool, at).await;
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_import_legacy_matches_factory_transactions_and_concurrent_race() -> TestResult {
    let corpus: Value = serde_json::from_str(RECOVERY_CORPUS)?;
    let now = integer_field(&corpus["capture"], "fixedDateEpochMs")?;
    for scenario in scenarios_for(&corpus, "importLegacy")? {
        let fixture = prepare_fixture_from(RECOVERY_CORPUS).await?;
        let replay = async {
            match scenario["name"].as_str() {
                Some("import_legacy_swallows_only_unique_candidate_conflicts") => {
                    install_unique_import_triggers(&fixture.pool).await?;
                }
                Some("import_legacy_non_unique_error_keeps_prior_candidate_commit") => {
                    sqlx::query(
                        "ALTER TABLE \"factory_open_runs\" ADD CONSTRAINT \"reject_import_role\" \
                         CHECK (\"role\" <> 'reject-import')",
                    )
                    .execute(&fixture.pool)
                    .await?;
                }
                _ => {}
            }
            replay_import_case(&fixture.pool, scenario, now).await
        }
        .await;
        let cleanup = fixture.destroy().await;
        replay?;
        cleanup?;
    }

    let fixture = prepare_fixture_from(RECOVERY_CORPUS).await?;
    let replay = replay_import_race(&fixture.pool, now).await;
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

async fn prepare_fixture() -> Result<PgFixture, Box<dyn Error>> {
    prepare_fixture_from(CORPUS).await
}

async fn prepare_fixture_from(source: &str) -> Result<PgFixture, Box<dyn Error>> {
    let corpus = serde_json::from_str(source)?;
    let (pool, schema) = fresh_pool().await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    seed_rows(&pool, &corpus).await?;
    Ok(PgFixture {
        pool,
        schema,
        corpus,
    })
}

async fn fresh_pool() -> Result<(PgPool, String), Box<dyn Error>> {
    let options = socket_options()?;
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await?;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let sequence = NEXT_SCHEMA_ID.fetch_add(1, Ordering::Relaxed);
    let schema = format!(
        "factory_open_runs_{}_{}_{}",
        std::process::id(),
        nonce,
        sequence
    );
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;

    let search_path = schema.clone();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |connection, _metadata| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?;
    Ok((pool, schema))
}

fn socket_options() -> Result<PgConnectOptions, Box<dyn Error>> {
    if std::env::var("SCARLETT_PG_TEST_DISPOSABLE")?.as_str() != "yes" {
        return Err("SCARLETT_PG_TEST_DISPOSABLE must be yes".into());
    }
    let socket_dir = std::env::var("SCARLETT_PG_TEST_SOCKET_DIR")?;
    let path = Path::new(&socket_dir);
    if !path.is_absolute() || !path.is_dir() {
        return Err(
            "SCARLETT_PG_TEST_SOCKET_DIR must be an existing absolute Unix socket directory".into(),
        );
    }
    let username = std::env::var("SCARLETT_PG_TEST_USER")?;
    let password = std::env::var("SCARLETT_PG_TEST_PASSWORD")?;
    Ok(PgConnectOptions::new()
        .host(&socket_dir)
        .database(DATABASE)
        .username(&username)
        .password(&password))
}

async fn seed_rows(pool: &PgPool, corpus: &Value) -> Result<(), Box<dyn Error>> {
    let runs = corpus["input"]["runs"].as_array().ok_or("fixture runs")?;
    for row in runs {
        seed_run(pool, row).await?;
    }
    let imports = corpus["input"]["imports"]
        .as_array()
        .ok_or("fixture imports")?;
    for row in imports {
        sqlx::query(
            "INSERT INTO factory_open_run_imports (kickoff_id, imported_at) \
             VALUES ($1, $2::timestamptz)",
        )
        .bind(string_field(row, "kickoff_id")?)
        .bind(string_field(row, "imported_at")?)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn seed_run(pool: &PgPool, row: &Value) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO factory_open_runs \
         (kickoff_id, binding_id, role, started_by, org_id, factory_project_id, work_item_id, \
          work_item_name, session_id, thread_id, branch, owner_id, heartbeat_at, started_at, \
          end_reason, ended_at, closed_at, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, \
                 $18::timestamptz)",
    )
    .bind(string_field(row, "kickoff_id")?)
    .bind(string_field(row, "binding_id")?)
    .bind(string_field(row, "role")?)
    .bind(string_field(row, "started_by")?)
    .bind(string_field(row, "org_id")?)
    .bind(string_field(row, "factory_project_id")?)
    .bind(string_field(row, "work_item_id")?)
    .bind(optional_string_field(row, "work_item_name")?)
    .bind(string_field(row, "session_id")?)
    .bind(string_field(row, "thread_id")?)
    .bind(string_field(row, "branch")?)
    .bind(optional_string_field(row, "owner_id")?)
    .bind(optional_integer_field(row, "heartbeat_at")?)
    .bind(optional_integer_field(row, "started_at")?)
    .bind(optional_string_field(row, "end_reason")?)
    .bind(optional_integer_field(row, "ended_at")?)
    .bind(optional_integer_field(row, "closed_at")?)
    .bind(string_field(row, "created_at")?)
    .execute(pool)
    .await?;
    Ok(())
}

async fn replay_known(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenarios = scenarios_for(corpus, "known")?;
    assert_eq!(scenarios.len(), 2);
    for scenario in scenarios {
        let requested = string_array(&scenario["args"]["kickoffIds"])?;
        let actual = known(pool, &requested)
            .await?
            .into_iter()
            .collect::<HashSet<_>>();
        assert_eq!(
            actual,
            captured_known_ids(scenario)?,
            "{}",
            scenario["name"]
        );
    }
    Ok(())
}

async fn replay_get(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenarios = scenarios_for(corpus, "get")?;
    assert_eq!(scenarios.len(), 7);
    for scenario in scenarios {
        let kickoff_id = string_field(&scenario["args"], "kickoffId")?;
        let actual = match get(pool, kickoff_id).await? {
            Some(view) => serde_json::to_value(view)?,
            None => json!({"$undefined":true}),
        };
        assert_eq!(
            actual, scenario["outcome"]["result"],
            "{}",
            scenario["name"]
        );
    }
    Ok(())
}

async fn replay_lists(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenarios = scenarios_for(corpus, "listByThread")?;
    assert_eq!(scenarios.len(), 2);
    for scenario in scenarios {
        let thread_id = string_field(&scenario["args"], "threadId")?;
        let actual = serde_json::to_value(list_by_thread(pool, thread_id).await?)?;
        assert_eq!(
            actual, scenario["outcome"]["result"],
            "{}",
            scenario["name"]
        );
    }
    Ok(())
}

async fn replay_list_running(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenarios = scenarios_for(corpus, "listRunning")?;
    assert_eq!(scenarios.len(), 2);
    for scenario in scenarios {
        let thread_id = string_field(&scenario["args"], "threadId")?;
        let actual = serde_json::to_value(list_running(pool, thread_id).await?)?;
        assert_eq!(
            actual, scenario["outcome"]["result"],
            "{}",
            scenario["name"]
        );
    }
    Ok(())
}

async fn replay_writes(pool: &PgPool, corpus: &Value) -> TestResult {
    replay_open(pool, corpus).await?;
    replay_heartbeat(pool, corpus).await?;
    replay_end(pool, corpus).await?;
    replay_close(pool, corpus).await?;
    replay_close_failure(pool, corpus).await?;
    Ok(())
}

async fn replay_open(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenario = scenario_named(corpus, "open_duplicate_changed_input_and_new_row")?;
    let args = &scenario["args"];
    let duplicate_run = run_from_value(&args["duplicateRun"])?;
    let new_run = run_from_value(&args["newRun"])?;
    let open_created_at_ms = integer_field(args, "createdAtMs")?;
    let duplicate = open(pool, &duplicate_run, open_created_at_ms).await?;
    let created = open(pool, &new_run, open_created_at_ms).await?;
    let views = database_views(pool, &["k-duplicate".into(), "k-new".into()]).await?;
    let duplicate_created_at_ms = created_at_ms(pool, &duplicate_run.kickoff_id).await?;
    let new_created_at_ms = created_at_ms(pool, &new_run.kickoff_id).await?;
    let actual = json!({
        "duplicate": duplicate,
        "created": created,
        "views": views,
        "duplicateCreatedAtMs": duplicate_created_at_ms,
        "createdAtMs": new_created_at_ms
    });
    assert_eq!(
        actual, scenario["outcome"]["result"],
        "{}",
        scenario["name"]
    );

    let failure = scenario_named(corpus, "open_propagates_non_unique_failure")?;
    assert_eq!(failure["outcome"]["error"]["name"], "Error");
    sqlx::query(
        "ALTER TABLE \"factory_open_runs\" ADD CONSTRAINT \"reject_open_role\" \
         CHECK (\"role\" <> 'reject-open')",
    )
    .execute(pool)
    .await?;
    let args = &failure["args"];
    let run = run_from_value(&args["run"])?;
    let created_at_ms = integer_field(args, "createdAtMs")?;
    match open(pool, &run, created_at_ms).await {
        Err(FactoryOpenRunsError::Database(sqlx::Error::Database(error)))
            if error.code().as_deref() == Some("23514") => {}
        Err(error) => return Err(format!("unexpected propagated open error: {error}").into()),
        Ok(_) => return Err("non-unique PostgreSQL failure was not propagated".into()),
    }
    Ok(())
}

async fn replay_heartbeat(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenario = scenario_named(corpus, "heartbeat_owner_end_and_closed_guards")?;
    let operations = scenario["args"]["operations"]
        .as_array()
        .ok_or("heartbeat operations")?;
    let mut results = Vec::with_capacity(operations.len());
    for operation in operations {
        results.push(
            heartbeat(
                pool,
                string_field(operation, "kickoffId")?,
                string_field(operation, "ownerId")?,
                integer_field(operation, "at")?,
            )
            .await?,
        );
    }
    let inspect = string_array(&scenario["args"]["inspect"])?;
    let actual = json!({
        "results": results,
        "views": database_views(pool, &inspect).await?
    });
    assert_eq!(
        actual, scenario["outcome"]["result"],
        "{}",
        scenario["name"]
    );
    Ok(())
}

async fn replay_end(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenario = scenario_named(corpus, "end_first_wins_and_only_unended_unclosed")?;
    let operations = scenario["args"]["operations"]
        .as_array()
        .ok_or("end operations")?;
    let mut results = Vec::with_capacity(operations.len());
    for operation in operations {
        results.push(
            end(
                pool,
                string_field(operation, "kickoffId")?,
                string_field(operation, "reason")?,
                integer_field(operation, "endedAt")?,
            )
            .await?,
        );
    }
    let inspect = string_array(&scenario["args"]["inspect"])?;
    let actual = json!({
        "results": results,
        "views": database_views(pool, &inspect).await?
    });
    assert_eq!(
        actual, scenario["outcome"]["result"],
        "{}",
        scenario["name"]
    );
    Ok(())
}

async fn replay_close(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenario = scenario_named(
        corpus,
        "close_retry_prunes_only_expired_closed_rows_in_thread",
    )?;
    let run = run_from_value(&scenario["args"]["run"])?;
    let at = integer_field(&scenario["args"], "at")?;
    let retry_at = integer_field(&scenario["args"], "retryAt")?;
    let inspect = string_array(&scenario["args"]["inspect"])?;

    close(pool, &run, at).await?;
    let first_closed_at = closed_at_ms(pool, &run.kickoff_id).await?;
    let first_views = database_views(pool, &inspect).await?;
    close(pool, &run, retry_at).await?;
    let retry_closed_at = closed_at_ms(pool, &run.kickoff_id).await?;
    let retry_views = database_views(pool, &inspect).await?;
    let actual = json!({
        "first": {"$undefined": true},
        "firstClosedAt": first_closed_at,
        "firstViews": first_views,
        "retry": {"$undefined": true},
        "retryClosedAt": retry_closed_at,
        "retryViews": retry_views
    });
    assert_eq!(
        actual, scenario["outcome"]["result"],
        "{}",
        scenario["name"]
    );
    Ok(())
}

async fn replay_close_failure(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenario = scenario_named(corpus, "close_update_survives_prune_failure")?;
    let run = run_from_value(&scenario["args"]["run"])?;
    let at = integer_field(&scenario["args"], "at")?;
    let inspect = string_array(&scenario["args"]["inspect"])?;

    sqlx::raw_sql(
        "CREATE TABLE \"factory_open_runs_delete_guard\" ( \
             \"kickoff_id\" TEXT NOT NULL REFERENCES \"factory_open_runs\" (\"kickoff_id\") \
         ); \
         INSERT INTO \"factory_open_runs_delete_guard\" (\"kickoff_id\") \
         VALUES ('k-close-prune-failure');",
    )
    .execute(pool)
    .await?;

    match close(pool, &run, at).await {
        Err(FactoryOpenRunsError::Database(sqlx::Error::Database(error)))
            if error.code().as_deref() == Some("23503") => {}
        Err(error) => return Err(format!("unexpected propagated close error: {error}").into()),
        Ok(()) => return Err("foreign-key prune failure was not propagated".into()),
    }

    let actual = json!({
        "targetClosedAt": closed_at_ms(pool, &run.kickoff_id).await?,
        "views": database_views(pool, &inspect).await?
    });
    assert_eq!(
        actual["targetClosedAt"], scenario["outcome"]["result"]["targetClosedAt"],
        "{}",
        scenario["name"]
    );
    assert_eq!(
        actual["views"], scenario["outcome"]["result"]["views"],
        "{}",
        scenario["name"]
    );
    Ok(())
}
async fn replay_takeover_case(pool: &PgPool, scenario: &Value, at: i64) -> TestResult {
    let args = &scenario["args"];
    let mut lost = Vec::new();
    for run in args["lost"].as_array().ok_or("takeover lost runs")? {
        lost.push(run_from_value(run)?);
    }
    let resume = run_from_value(&args["resume"])?;
    let inspect = string_array(&args["inspect"])?;
    let expected = &scenario["outcome"]["result"];

    if expected.get("error").is_some() {
        match take_over(pool, &lost, &resume, at).await {
            Err(FactoryOpenRunsError::Database(sqlx::Error::Database(error)))
                if error.code().as_deref() == Some("23514") => {}
            Err(error) => {
                return Err(format!("unexpected propagated takeover error: {error}").into());
            }
            Ok(_) => return Err("non-unique takeover failure was not propagated".into()),
        }
        assert_eq!(
            database_views(pool, &inspect).await?,
            expected["views"],
            "{}",
            scenario["name"]
        );
    } else {
        let took_over = take_over(pool, &lost, &resume, at).await?;
        let actual = json!({
            "tookOver": took_over,
            "views": database_views(pool, &inspect).await?
        });
        assert_eq!(actual, expected.clone(), "{}", scenario["name"]);
    }
    if scenario["name"] == "takeover_success_aborts_all_and_opens_resume" {
        let lost_run = lost.first().ok_or("successful takeover lacks a lost run")?;
        assert_eq!(closed_at_ms(pool, &lost_run.kickoff_id).await?, None);
        close(pool, lost_run, at).await?;
        assert_eq!(closed_at_ms(pool, &lost_run.kickoff_id).await?, Some(at));
        let retained = get(pool, &lost_run.kickoff_id)
            .await?
            .ok_or("closed takeover row disappeared before retention")?;
        assert_eq!(
            retained
                .end
                .as_ref()
                .map(|end| (end.reason.as_str(), end.ended_at)),
            Some(("aborted", at))
        );
    }
    Ok(())
}

async fn replay_takeover_race(pool: &PgPool, at: i64) -> TestResult {
    let lost_run = factory_run(
        "k-takeover-race",
        "thread-takeover-race",
        Some("race-owner"),
        Some(1200),
    );
    let left_lost = vec![lost_run.clone()];
    let right_lost = vec![lost_run];
    let left_resume = factory_run("k-takeover-race-left", "thread-takeover-race", None, None);
    let right_resume = factory_run("k-takeover-race-right", "thread-takeover-race", None, None);
    let left = take_over(pool, &left_lost, &left_resume, at);
    let right = take_over(pool, &right_lost, &right_resume, at);
    let (left, right) = tokio::join!(left, right);
    let left = left?;
    let right = right?;
    assert_ne!(left, right);

    let view = get(pool, "k-takeover-race")
        .await?
        .ok_or("concurrent takeover lost its source row")?;
    assert_eq!(serde_json::to_value(view)?["end"]["reason"], "aborted");
    let row = sqlx::query(
        "SELECT COUNT(*) AS count FROM \"factory_open_runs\" \
         WHERE \"kickoff_id\" = ANY($1)",
    )
    .bind(vec![
        "k-takeover-race-left".to_owned(),
        "k-takeover-race-right".to_owned(),
    ])
    .fetch_one(pool)
    .await?;
    let resume_count: i64 = row.try_get("count")?;
    assert_eq!(resume_count, 1);
    Ok(())
}

async fn replay_import_case(pool: &PgPool, scenario: &Value, now: i64) -> TestResult {
    let args = &scenario["args"];
    let thread_id = string_field(args, "threadId")?;
    let mut runs = Vec::new();
    for run in args["runs"].as_array().ok_or("legacy runs")? {
        runs.push(run_from_value(run)?);
    }
    let inspect = string_array(&args["inspect"])?;
    let expected = &scenario["outcome"]["result"];

    if expected.get("error").is_some() {
        match import_legacy(pool, thread_id, &runs, now).await {
            Err(FactoryOpenRunsError::Database(sqlx::Error::Database(error)))
                if error.code().as_deref() == Some("23514") => {}
            Err(error) => {
                return Err(format!("unexpected propagated import error: {error}").into());
            }
            Ok(()) => return Err("non-unique import failure was not propagated".into()),
        }
    } else {
        import_legacy(pool, thread_id, &runs, now).await?;
    }

    let actual_markers = serde_json::to_value(imported_ids(pool).await?)?;
    assert_eq!(actual_markers, expected["markers"], "{}", scenario["name"]);
    assert_eq!(
        database_views(pool, &inspect).await?,
        expected["views"],
        "{}",
        scenario["name"]
    );
    Ok(())
}

async fn replay_import_race(pool: &PgPool, now: i64) -> TestResult {
    let candidate = factory_run(
        "k-import-race",
        "thread-import-race",
        Some("import-owner"),
        Some(now),
    );
    let candidates = [candidate];
    let first = import_legacy(pool, "thread-import-race", &candidates, now);
    let second = import_legacy(pool, "thread-import-race", &candidates, now);
    let (first, second) = tokio::join!(first, second);
    first?;
    second?;

    assert!(
        imported_ids(pool)
            .await?
            .iter()
            .any(|kickoff_id| kickoff_id == "k-import-race")
    );
    let row = sqlx::query(
        "SELECT COUNT(*) AS count FROM \"factory_open_runs\" WHERE \"kickoff_id\" = $1",
    )
    .bind("k-import-race")
    .fetch_one(pool)
    .await?;
    let run_count: i64 = row.try_get("count")?;
    assert_eq!(run_count, 1);
    Ok(())
}

async fn install_unique_import_triggers(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    sqlx::raw_sql(
        r#"
        CREATE FUNCTION reject_recovery_unique_inserts() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF (TG_TABLE_NAME = 'factory_open_run_imports' AND NEW.kickoff_id = 'k-import-marker-unique')
                OR (TG_TABLE_NAME = 'factory_open_runs' AND NEW.kickoff_id = 'k-import-run-unique') THEN
                RAISE EXCEPTION USING ERRCODE = '23505', MESSAGE = 'synthetic unique violation';
            END IF;
            RETURN NEW;
        END;
        $$;
        CREATE TRIGGER reject_import_marker_unique
            BEFORE INSERT ON factory_open_run_imports
            FOR EACH ROW EXECUTE FUNCTION reject_recovery_unique_inserts();
        CREATE TRIGGER reject_import_run_unique
            BEFORE INSERT ON factory_open_runs
            FOR EACH ROW EXECUTE FUNCTION reject_recovery_unique_inserts();
        "#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn scenarios_for<'a>(corpus: &'a Value, op: &str) -> Result<Vec<&'a Value>, Box<dyn Error>> {
    Ok(corpus["scenarios"]
        .as_array()
        .ok_or("fixture scenarios")?
        .iter()
        .filter(|scenario| scenario["op"].as_str() == Some(op))
        .collect())
}

fn scenario_named<'a>(corpus: &'a Value, name: &str) -> Result<&'a Value, Box<dyn Error>> {
    corpus["scenarios"]
        .as_array()
        .ok_or("fixture scenarios")?
        .iter()
        .find(|scenario| scenario["name"].as_str() == Some(name))
        .ok_or_else(|| format!("missing fixture scenario {name}").into())
}

async fn database_views(pool: &PgPool, kickoff_ids: &[String]) -> Result<Value, Box<dyn Error>> {
    let mut views = serde_json::Map::new();
    for kickoff_id in kickoff_ids {
        let view = match get(pool, kickoff_id).await? {
            Some(view) => serde_json::to_value(view)?,
            None => json!({"$undefined":true}),
        };
        views.insert(kickoff_id.clone(), view);
    }
    Ok(Value::Object(views))
}

async fn imported_ids(pool: &PgPool) -> Result<Vec<String>, Box<dyn Error>> {
    let rows = sqlx::query(
        "SELECT \"kickoff_id\" FROM \"factory_open_run_imports\" ORDER BY \"kickoff_id\"",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| row.try_get("kickoff_id"))
        .collect::<Result<Vec<_>, _>>()?)
}

async fn created_at_ms(pool: &PgPool, kickoff_id: &str) -> Result<i64, Box<dyn Error>> {
    let row = sqlx::query(
        "SELECT FLOOR(EXTRACT(EPOCH FROM \"created_at\") * 1000)::bigint AS created_at_ms \
         FROM \"factory_open_runs\" WHERE \"kickoff_id\" = $1",
    )
    .bind(kickoff_id)
    .fetch_one(pool)
    .await?;
    Ok(row.try_get("created_at_ms")?)
}

async fn closed_at_ms(pool: &PgPool, kickoff_id: &str) -> Result<Option<i64>, Box<dyn Error>> {
    let row =
        sqlx::query("SELECT \"closed_at\" FROM \"factory_open_runs\" WHERE \"kickoff_id\" = $1")
            .bind(kickoff_id)
            .fetch_one(pool)
            .await?;
    Ok(row.try_get("closed_at")?)
}

fn captured_known_ids(scenario: &Value) -> Result<HashSet<String>, Box<dyn Error>> {
    Ok(string_array(&scenario["outcome"]["result"]["$set"])?
        .into_iter()
        .collect())
}

fn string_array(value: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    value
        .as_array()
        .ok_or("fixture value is not an array")?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or("fixture item is not a string".into())
        })
        .collect()
}

fn string_field<'a>(row: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    row.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("fixture field {key} is not a string").into())
}

fn integer_field(row: &Value, key: &str) -> Result<i64, Box<dyn Error>> {
    row.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("fixture field {key} is not an i64").into())
}

fn run_from_value(row: &Value) -> Result<FactoryOpenRun, Box<dyn Error>> {
    Ok(FactoryOpenRun {
        kickoff_id: string_field(row, "kickoffId")?.to_owned(),
        binding_id: string_field(row, "bindingId")?.to_owned(),
        role: string_field(row, "role")?.to_owned(),
        started_by: string_field(row, "startedBy")?.to_owned(),
        org_id: string_field(row, "orgId")?.to_owned(),
        factory_project_id: string_field(row, "factoryProjectId")?.to_owned(),
        work_item_id: string_field(row, "workItemId")?.to_owned(),
        work_item_name: optional_string_field(row, "workItemName")?.map(str::to_owned),
        session_id: string_field(row, "sessionId")?.to_owned(),
        thread_id: string_field(row, "threadId")?.to_owned(),
        branch: string_field(row, "branch")?.to_owned(),
        owner_id: optional_string_field(row, "ownerId")?.map(str::to_owned),
        heartbeat_at: optional_integer_field(row, "heartbeatAt")?,
        started_at: optional_integer_field(row, "startedAt")?,
    })
}

fn factory_run(
    kickoff_id: &str,
    thread_id: &str,
    owner_id: Option<&str>,
    heartbeat_at: Option<i64>,
) -> FactoryOpenRun {
    FactoryOpenRun {
        kickoff_id: kickoff_id.to_owned(),
        binding_id: format!("binding-{kickoff_id}"),
        role: "builder".to_owned(),
        started_by: "actor-test".to_owned(),
        org_id: "org-test".to_owned(),
        factory_project_id: "project-test".to_owned(),
        work_item_id: format!("work-{kickoff_id}"),
        work_item_name: None,
        session_id: format!("session-{kickoff_id}"),
        thread_id: thread_id.to_owned(),
        branch: "main".to_owned(),
        owner_id: owner_id.map(str::to_owned),
        heartbeat_at,
        started_at: None,
    }
}

fn optional_string_field<'a>(row: &'a Value, key: &str) -> Result<Option<&'a str>, Box<dyn Error>> {
    match row.get(key) {
        Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        _ => Err(format!("fixture field {key} is not nullable text").into()),
    }
}

fn optional_integer_field(row: &Value, key: &str) -> Result<Option<i64>, Box<dyn Error>> {
    match row.get(key) {
        Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("fixture field {key} is not an i64").into()),
        _ => Err(format!("fixture field {key} is not nullable i64").into()),
    }
}
