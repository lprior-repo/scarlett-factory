//! `@mastra/pg` observational-memory lifecycle (`dist/index.js:15186-15870`), checked against
//! rows recorded from the shipped dist by `tests/fixtures/om_lifecycle/generate.mjs`.
//!
//! The replay runs the same operations in the same order, with the same clock instants and
//! inputs, and after every step compares the recorded result and the whole table. The one column
//! removed before comparing is `lastBufferedAtTimeZ`: the dist's insert never writes it, so it is
//! the column default `now()` (`schema.sql`), a database clock no replay can reproduce.

use std::{
    error::Error,
    future::Future,
    io,
    str::FromStr,
    sync::atomic::{AtomicI64, AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use mastra_memory::om::record::ObservationalMemoryRecord;
use mastra_pg::{
    om_lifecycle::{
        CommitInput, CommitOutcome, FixedClock, OmClock, OmLifecycleError, ReflectionInput,
        clear_observational_memory, commit_active_observations, create_reflection_generation,
        set_buffering_observation_flag, set_buffering_reflection_flag, set_observing_flag,
        set_pending_message_tokens, set_reflecting_flag, update_active_observations,
    },
    om_record::{get_observational_memory, insert_observational_memory_record, lookup_key},
};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

/// Builds a URL on the port the runner picked for this run (`SCARLETT_PARITY_PG_PORT`).
fn lab_url(database: &str) -> Result<String, Box<dyn Error>> {
    let port = std::env::var("SCARLETT_PARITY_PG_PORT")
        .map_err(|_| "SCARLETT_PARITY_PG_PORT names the runner's PostgreSQL port")?;
    Ok(format!(
        "postgres://factory:factory@127.0.0.1:{port}/{database}"
    ))
}

/// The runner's schema template: the shipped application schema plus its fixtures, built once per run.
const TEMPLATE_DB: &str = "scarlett_rust_parity_template";
const REPLAY: &str = include_str!("fixtures/om_lifecycle/replay.json");

const THREAD: &str = "thread-om";
const RESOURCE: &str = "resource-om";
const R1: &str = "om-r1";
const R2: &str = "om-r2";
const R3: &str = "om-r3";

/// Fields of a record that the replay compares (`reflection-*` results, as recorded).
const RECORD_KEYS: [&str; 7] = [
    "id",
    "generationCount",
    "activeObservations",
    "observationTokenCount",
    "totalTokensObserved",
    "pendingMessageTokens",
    "supersededBy",
];

static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

/// Runs `body` against a fresh database that has the recorded schema, then drops it.
///
/// The database is UTC, as in `generate.mjs`, so `createdAtZ` and friends match the recording.
async fn with_database<F, Fut>(body: F) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error>>>,
{
    let marker = lab_url("scarlett_pg_workflow_test")?;
    let admin_url = lab_url("postgres")?;
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes")
        || std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL").as_deref() != Ok(marker.as_str())
    {
        return Err(
            io::Error::other("om lifecycle tests require the disposable PostgreSQL lab").into(),
        );
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let name = format!(
        "om_lifecycle_{}_{nanos}_{}",
        std::process::id(),
        NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
    );
    let mut admin = PgConnection::connect(&admin_url).await?;
    sqlx::query(&format!(
        "CREATE DATABASE \"{name}\" TEMPLATE \"{TEMPLATE_DB}\""
    ))
    .execute(&mut admin)
    .await?;
    sqlx::query(&format!("ALTER DATABASE \"{name}\" SET timezone TO 'UTC'"))
        .execute(&mut admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(PgConnectOptions::from_str(&admin_url)?.database(&name))
        .await?;
    let outcome: Result<(), Box<dyn Error>> = async { body(pool.clone()).await }.await;
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
        .execute(&mut admin)
        .await?;
    outcome
}

fn without_db_clock(mut row: Value) -> Value {
    if let Some(object) = row.as_object_mut() {
        object.remove("lastBufferedAtTimeZ");
    }
    row
}

async fn table_rows(pool: &PgPool) -> Result<Vec<Value>, Box<dyn Error>> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(t) FROM public.mastra_observational_memory t ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(without_db_clock).collect())
}

fn config() -> Value {
    json!({"scope": "thread", "observation": {"messageTokens": 500}})
}

fn initial_record() -> ObservationalMemoryRecord {
    ObservationalMemoryRecord {
        id: R1.to_owned(),
        scope: "thread".to_owned(),
        thread_id: Some(THREAD.to_owned()),
        resource_id: RESOURCE.to_owned(),
        created_at_ms: 1000,
        updated_at_ms: 1000,
        last_observed_at_ms: None,
        origin_type: "initial".to_owned(),
        generation_count: 0,
        active_observations: "obs-1".to_owned(),
        buffered_observation_chunks: None,
        buffered_observations: None,
        buffered_observation_tokens: None,
        buffered_reflection: None,
        buffered_reflection_tokens: None,
        buffered_reflection_input_tokens: None,
        reflected_observation_line_count: None,
        total_tokens_observed: 10,
        observation_token_count: 10,
        pending_message_tokens: 0,
        is_reflecting: false,
        is_observing: false,
        is_buffering_observation: false,
        is_buffering_reflection: false,
        last_buffered_at_tokens: 0,
        last_buffered_at_time_ms: None,
        config: config(),
        metadata: None,
        observed_message_ids: None,
        observed_timezone: Some("UTC".to_owned()),
        superseded_by: None,
    }
}

async fn seed(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    insert_observational_memory_record(pool, &initial_record()).await?;
    Ok(())
}

async fn current(pool: &PgPool) -> Result<ObservationalMemoryRecord, Box<dyn Error>> {
    get_observational_memory(pool, Some(THREAD), RESOURCE)
        .await?
        .ok_or_else(|| "no live observational memory record".into())
}

async fn set_last_observed_at(pool: &PgPool, id: &str, at: &str) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"UPDATE public.mastra_observational_memory
        SET "lastObservedAt" = $1::timestamp, "lastObservedAtZ" = $1::timestamptz
        WHERE id = $2"#,
    )
    .bind(at)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// A clock the test advances while a reflection waits on the lookup lock.
struct AdvancingClock(AtomicI64);

impl OmClock for AdvancingClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn outcome_json(outcome: CommitOutcome) -> Value {
    match outcome {
        CommitOutcome::Applied => json!({"applied": true}),
        CommitOutcome::Retired => json!({"applied": false, "reason": "retired"}),
        CommitOutcome::Conflict => json!({"applied": false, "reason": "conflict"}),
    }
}

fn record_json(record: &ObservationalMemoryRecord) -> Value {
    json!({
        "id": record.id,
        "generationCount": record.generation_count,
        "activeObservations": record.active_observations,
        "observationTokenCount": record.observation_token_count,
        "totalTokensObserved": record.total_tokens_observed,
        "pendingMessageTokens": record.pending_message_tokens,
        "supersededBy": record.superseded_by,
    })
}

fn pick_record_keys(value: &Value) -> Value {
    Value::Object(
        RECORD_KEYS
            .iter()
            .map(|key| ((*key).to_owned(), value[*key].clone()))
            .collect(),
    )
}

/// Runs one recorded step with the recorded clock instant and the recorded inputs, and returns
/// the result in the shape `generate.mjs` records it.
async fn run_step(pool: &PgPool, name: &str, at_ms: i64) -> Result<Value, Box<dyn Error>> {
    let clock = FixedClock(at_ms);
    let ids_m1_m2 = json!(["m1", "m2"]);
    let ids_m3 = json!(["m3"]);
    Ok(match name {
        "insert-r1" => {
            seed(pool).await?;
            Value::Null
        }
        "commit-r1-applied" => outcome_json(
            commit_active_observations(
                pool,
                CommitInput {
                    id: R1,
                    observations: "obs-2",
                    token_count: 12.4,
                    last_observed_at_ms: 2000,
                    expected_active_observations: Some("obs-1"),
                    observed_message_ids: Some(&ids_m1_m2),
                },
                &clock,
            )
            .await?,
        ),
        "commit-r1-conflict" => outcome_json(
            commit_active_observations(
                pool,
                CommitInput {
                    id: R1,
                    observations: "obs-lost",
                    token_count: 1.0,
                    last_observed_at_ms: 2100,
                    expected_active_observations: Some("obs-1"),
                    observed_message_ids: None,
                },
                &clock,
            )
            .await?,
        ),
        "pending-r1" => {
            set_pending_message_tokens(pool, &clock, R1, 7.6).await?;
            Value::Null
        }
        "observing-r1-on" => {
            set_observing_flag(pool, &clock, R1, true).await?;
            Value::Null
        }
        "reflecting-r1-on" => {
            set_reflecting_flag(pool, &clock, R1, true).await?;
            Value::Null
        }
        "buffering-observation-r1-on" => {
            set_buffering_observation_flag(pool, &clock, R1, true, Some(40.4)).await?;
            Value::Null
        }
        "buffering-observation-r1-off" => {
            set_buffering_observation_flag(pool, &clock, R1, false, None).await?;
            Value::Null
        }
        "buffering-reflection-r1-on" => {
            set_buffering_reflection_flag(pool, &clock, R1, true).await?;
            Value::Null
        }
        "reflection-equal-r2" => {
            let snapshot = current(pool).await?;
            record_json(
                &create_reflection_generation(
                    pool,
                    ReflectionInput {
                        current_record: &snapshot,
                        reflection: "refl-A",
                        token_count: 5,
                        new_record_id: R2,
                    },
                    &clock,
                )
                .await?,
            )
        }
        "commit-superseded-r1-retired" => outcome_json(
            commit_active_observations(
                pool,
                CommitInput {
                    id: R1,
                    observations: "obs-late",
                    token_count: 3.0,
                    last_observed_at_ms: 4100,
                    expected_active_observations: None,
                    observed_message_ids: None,
                },
                &clock,
            )
            .await?,
        ),
        "commit-r2-applied" => outcome_json(
            commit_active_observations(
                pool,
                CommitInput {
                    id: R2,
                    observations: "refl-A\n\nobs-3",
                    token_count: 9.0,
                    last_observed_at_ms: 4200,
                    expected_active_observations: None,
                    observed_message_ids: Some(&ids_m3),
                },
                &clock,
            )
            .await?,
        ),
        "pending-superseded-r1-resolves-to-r2" => {
            set_pending_message_tokens(pool, &clock, R1, 9.5).await?;
            Value::Null
        }
        "reflection-tail-append-r3" => {
            let mut snapshot = current(pool).await?;
            snapshot.active_observations = "refl-A".to_owned();
            snapshot.observation_token_count = 5;
            record_json(
                &create_reflection_generation(
                    pool,
                    ReflectionInput {
                        current_record: &snapshot,
                        reflection: "refl-B",
                        token_count: 6,
                        new_record_id: R3,
                    },
                    &clock,
                )
                .await?,
            )
        }
        "buffering-reflection-superseded-r2-off" => {
            set_buffering_reflection_flag(pool, &clock, R2, false).await?;
            Value::Null
        }
        "subms-observed-r3" => {
            set_last_observed_at(pool, R3, "1970-01-01 00:00:00.001500").await?;
            Value::Null
        }
        "read-subms-observed-r3" => json!(current(pool).await?.last_observed_at_ms),
        "subms-negative-observed-r3" => {
            set_last_observed_at(pool, R3, "1969-12-31 23:59:59.998500").await?;
            Value::Null
        }
        "read-subms-negative-observed-r3" => json!(current(pool).await?.last_observed_at_ms),
        "clear-thread" => {
            clear_observational_memory(pool, Some(THREAD), RESOURCE).await?;
            Value::Null
        }
        other => return Err(format!("replay has no Rust step for {other}").into()),
    })
}

#[tokio::test]
async fn replay_matches_recorded_dist_results_and_rows_after_every_step()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        let replay: Value = serde_json::from_str(REPLAY)?;
        let steps = replay["steps"].as_array().ok_or("replay has no steps")?;
        for step in steps {
            let name = step["name"].as_str().ok_or("step without a name")?;
            let at_ms = step["atMs"].as_i64().ok_or("step without atMs")?;
            assert_eq!(
                step["result"]["ok"],
                json!(true),
                "recorded error in {name}"
            );

            let observed = run_step(&pool, name, at_ms).await?;
            let expected = &step["result"]["value"];
            let expected = if name.starts_with("reflection-") {
                pick_record_keys(expected)
            } else {
                expected.clone()
            };
            let observed = if name.starts_with("reflection-") {
                pick_record_keys(&observed)
            } else {
                observed
            };
            assert_eq!(observed, expected, "result of {name}");

            let expected_rows: Vec<Value> = step["rows"]
                .as_array()
                .ok_or("step without rows")?
                .iter()
                .cloned()
                .map(without_db_clock)
                .collect();
            assert_eq!(table_rows(&pool).await?, expected_rows, "rows after {name}");
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn commit_applies_only_when_the_expected_observations_still_match()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        let clock = FixedClock(2000);
        let applied = commit_active_observations(
            &pool,
            CommitInput {
                id: R1,
                observations: "obs-2",
                token_count: 12.4,
                last_observed_at_ms: 2000,
                expected_active_observations: Some("obs-1"),
                observed_message_ids: None,
            },
            &clock,
        )
        .await?;
        assert_eq!(applied, CommitOutcome::Applied);
        let stored = current(&pool).await?;
        assert_eq!(stored.active_observations, "obs-2");
        assert_eq!(stored.observation_token_count, 12);
        assert_eq!(stored.last_observed_at_ms, Some(2000));

        let conflict = commit_active_observations(
            &pool,
            CommitInput {
                id: R1,
                observations: "obs-lost",
                token_count: 1.0,
                last_observed_at_ms: 2100,
                expected_active_observations: Some("obs-1"),
                observed_message_ids: None,
            },
            &clock,
        )
        .await?;
        assert_eq!(conflict, CommitOutcome::Conflict);
        assert_eq!(current(&pool).await?.active_observations, "obs-2");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn update_active_observations_reports_a_write_that_was_not_applied()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        let clock = FixedClock(2100);
        let conflict = update_active_observations(
            &pool,
            CommitInput {
                id: R1,
                observations: "obs-lost",
                token_count: 1.0,
                last_observed_at_ms: 2100,
                expected_active_observations: Some("not-stored"),
                observed_message_ids: None,
            },
            &clock,
        )
        .await;
        assert!(matches!(conflict, Err(OmLifecycleError::Changed { ref id }) if id == R1));
        assert_eq!(current(&pool).await?.active_observations, "obs-1");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn commit_on_a_superseded_record_reports_retired_and_writes_nothing()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        let snapshot = current(&pool).await?;
        create_reflection_generation(
            &pool,
            ReflectionInput {
                current_record: &snapshot,
                reflection: "refl-A",
                token_count: 5,
                new_record_id: R2,
            },
            &FixedClock(4000),
        )
        .await?;
        let outcome = commit_active_observations(
            &pool,
            CommitInput {
                id: R1,
                observations: "obs-late",
                token_count: 3.0,
                last_observed_at_ms: 4100,
                expected_active_observations: None,
                observed_message_ids: None,
            },
            &FixedClock(4100),
        )
        .await?;
        assert_eq!(outcome, CommitOutcome::Retired);
        let old = get_observational_memory(&pool, Some(THREAD), RESOURCE).await?;
        assert_eq!(old.map(|record| record.id), Some(R2.to_owned()));
        assert_eq!(table_rows(&pool).await?.len(), 2);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn reflection_on_equal_observations_replaces_them_with_the_reflection()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        let snapshot = current(&pool).await?;
        let created = create_reflection_generation(
            &pool,
            ReflectionInput {
                current_record: &snapshot,
                reflection: "refl-A",
                token_count: 5,
                new_record_id: R2,
            },
            &FixedClock(4000),
        )
        .await?;
        assert_eq!(created.id, R2);
        assert_eq!(created.generation_count, 1);
        assert_eq!(created.active_observations, "refl-A");
        assert_eq!(created.observation_token_count, 5);
        assert_eq!(created.superseded_by, None);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn reflection_on_an_appended_snapshot_keeps_the_tail() -> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        let mut snapshot = current(&pool).await?;
        create_reflection_generation(
            &pool,
            ReflectionInput {
                current_record: &snapshot,
                reflection: "refl-A",
                token_count: 5,
                new_record_id: R2,
            },
            &FixedClock(4000),
        )
        .await?;
        commit_active_observations(
            &pool,
            CommitInput {
                id: R2,
                observations: "refl-A\n\nobs-3",
                token_count: 9.0,
                last_observed_at_ms: 4200,
                expected_active_observations: None,
                observed_message_ids: None,
            },
            &FixedClock(4200),
        )
        .await?;
        snapshot = current(&pool).await?;
        snapshot.active_observations = "refl-A".to_owned();
        snapshot.observation_token_count = 5;
        let appended = create_reflection_generation(
            &pool,
            ReflectionInput {
                current_record: &snapshot,
                reflection: "refl-B",
                token_count: 6,
                new_record_id: R3,
            },
            &FixedClock(5000),
        )
        .await?;
        assert_eq!(appended.id, R3);
        assert_eq!(appended.generation_count, 2);
        assert_eq!(appended.active_observations, "refl-B\n\nobs-3");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn pending_tokens_on_a_superseded_record_resolve_to_the_live_head()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        let snapshot = current(&pool).await?;
        create_reflection_generation(
            &pool,
            ReflectionInput {
                current_record: &snapshot,
                reflection: "refl-A",
                token_count: 5,
                new_record_id: R2,
            },
            &FixedClock(4000),
        )
        .await?;
        set_pending_message_tokens(&pool, &FixedClock(4300), R1, 9.5).await?;
        let live = current(&pool).await?;
        assert_eq!(live.id, R2);
        assert_eq!(live.pending_message_tokens, 10);
        let stored_old: i64 = sqlx::query_scalar(
            "SELECT \"pendingMessageTokens\"::bigint FROM public.mastra_observational_memory WHERE id = $1",
        )
        .bind(R1)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored_old, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn flags_are_written_to_the_record_and_observation_flag_keeps_its_token_mark()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        set_observing_flag(&pool, &FixedClock(3100), R1, true).await?;
        set_reflecting_flag(&pool, &FixedClock(3200), R1, true).await?;
        set_buffering_observation_flag(&pool, &FixedClock(3300), R1, true, Some(40.4)).await?;
        set_buffering_reflection_flag(&pool, &FixedClock(3500), R1, true).await?;
        let on = get_observational_memory(&pool, Some(THREAD), RESOURCE).await?;
        let on = on.ok_or("record missing")?;
        assert!(on.is_observing && on.is_reflecting);
        assert!(on.is_buffering_observation && on.is_buffering_reflection);
        assert_eq!(on.last_buffered_at_tokens, 40);

        set_buffering_observation_flag(&pool, &FixedClock(3400), R1, false, None).await?;
        let off = current(&pool).await?;
        assert!(!off.is_buffering_observation);
        assert!(off.is_buffering_reflection);
        assert_eq!(off.last_buffered_at_tokens, 40);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn clear_removes_every_generation_for_the_lookup_key() -> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        clear_observational_memory(&pool, Some(THREAD), RESOURCE).await?;
        assert!(table_rows(&pool).await?.is_empty());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn two_commits_on_the_same_expected_observations_apply_exactly_once()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        let first = CommitInput {
            id: R1,
            observations: "obs-2",
            token_count: 12.4,
            last_observed_at_ms: 2000,
            expected_active_observations: Some("obs-1"),
            observed_message_ids: None,
        };
        let second = CommitInput {
            observations: "obs-3",
            token_count: 13.0,
            last_observed_at_ms: 2001,
            ..first
        };
        let (a, b) = tokio::join!(
            commit_active_observations(&pool, first, &FixedClock(2000)),
            commit_active_observations(&pool, second, &FixedClock(2001)),
        );
        let outcomes = [a?, b?];
        let applied = outcomes
            .iter()
            .filter(|o| **o == CommitOutcome::Applied)
            .count();
        let conflict = outcomes
            .iter()
            .filter(|o| **o == CommitOutcome::Conflict)
            .count();
        assert_eq!((applied, conflict), (1, 1));
        let stored = current(&pool).await?.active_observations;
        assert!(stored == "obs-2" || stored == "obs-3");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn two_reflections_on_the_same_snapshot_resolve_to_one_generation()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        let snapshot = current(&pool).await?;
        let make = |at_ms: i64| {
            let pool = &pool;
            let snapshot = &snapshot;
            async move {
                create_reflection_generation(
                    pool,
                    ReflectionInput {
                        current_record: snapshot,
                        reflection: "refl-A",
                        token_count: 5,
                        new_record_id: R2,
                    },
                    &FixedClock(at_ms),
                )
                .await
            }
        };
        let (a, b) = tokio::join!(make(4000), make(4001));
        assert_eq!(a?.id, R2);
        assert_eq!(b?.id, R2);
        assert_eq!(table_rows(&pool).await?.len(), 2);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn reflection_takes_its_clock_reading_after_the_lookup_lock() -> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool).await?;
        let snapshot = current(&pool).await?;
        let clock = AdvancingClock(AtomicI64::new(4000));
        let clock_ref = &clock;
        let mut holder = PgConnection::connect_with(&pool.connect_options()).await?;
        let mut held = holder.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(lookup_key(Some(THREAD), RESOURCE))
            .execute(&mut *held)
            .await?;
        let reflection = create_reflection_generation(
            &pool,
            ReflectionInput {
                current_record: &snapshot,
                reflection: "refl-A",
                token_count: 5,
                new_record_id: R2,
            },
            clock_ref,
        );
        let release = async move {
            clock_ref.0.store(9000, Ordering::SeqCst);
            held.commit().await
        };
        let (record, released) = tokio::join!(reflection, release);
        released?;
        let record = record?;
        assert_eq!(record.created_at_ms, 9000);
        assert_eq!(record.updated_at_ms, 9000);
        Ok(())
    })
    .await
}
