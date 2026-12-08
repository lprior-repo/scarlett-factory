//! `commitActiveObservationsToHead` (`dist/src-CHDmfrJu.js:34075`) against the disposable
//! PostgreSQL lab: each case builds a real lineage with the `mastra-pg` lifecycle and checks the
//! commit outcome and the rows it leaves behind.

use std::{
    cell::{Cell, RefCell},
    error::Error,
    future::Future,
    io,
    str::FromStr,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use mastra_memory::om::observation_groups::ObservationGroup;
use mastra_memory::om::record::ObservationalMemoryRecord;
use mastra_om::observe::commit::{Composed, HeadCommit, commit_to_head};
use mastra_om::observe::compose::ProcessedObservations;
use mastra_pg::{
    om_lifecycle::{
        CommitInput, FixedClock, ReflectionInput, clear_observational_memory,
        commit_active_observations, create_reflection_generation,
    },
    om_record::{InitializeInput, get_observational_memory, initialize_observational_memory},
};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

/// Lab marker the shared `support::pool` also requires; scratch databases are created under the
/// admin database of the same server.
const LAB_MARKER_URL: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test";
const ADMIN_URL: &str = "postgres://factory:factory@127.0.0.1:54339/postgres";
const SCHEMA: &str = include_str!("../../mastra-pg/tests/fixtures/om_lifecycle/schema.sql");

const THREAD: &str = "thread-observe";
const RESOURCE: &str = "resource-observe";
static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

/// Runs `body` against a fresh database with the recorded schema, then drops it.
async fn with_database<F, Fut>(body: F) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error>>>,
{
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes")
        || std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL").as_deref() != Ok(LAB_MARKER_URL)
    {
        return Err(
            io::Error::other("observe commit tests require the disposable PostgreSQL lab").into(),
        );
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let name = format!(
        "observe_commit_{}_{nanos}_{}",
        std::process::id(),
        NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
    );
    let mut admin = PgConnection::connect(ADMIN_URL).await?;
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut admin)
        .await?;
    sqlx::query(&format!("ALTER DATABASE \"{name}\" SET timezone TO 'UTC'"))
        .execute(&mut admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(PgConnectOptions::from_str(ADMIN_URL)?.database(&name))
        .await?;
    let outcome: Result<(), Box<dyn Error>> = async {
        sqlx::raw_sql(SCHEMA).execute(&pool).await?;
        body(pool.clone()).await
    }
    .await;
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
        .execute(&mut admin)
        .await?;
    outcome
}

fn processed(observations: &str, observed: &[&str]) -> ProcessedObservations<'static> {
    ProcessedObservations {
        composed: Composed {
            observations: observations.to_owned(),
            observation_tokens: 10.0,
            last_observed_at_ms: 1_000,
            observed_message_ids: json!(observed),
        },
        cycle_observation_tokens: 0,
        new_observation_group: None,
        last_observed_at_iso: String::new(),
        suggested_continuation: None,
        current_task: None,
        thread_title: None,
        extracted_values: Vec::new(),
        extraction_failures: Vec::new(),
        extractors: None,
    }
}

fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

async fn init_r1(pool: &PgPool) -> Result<ObservationalMemoryRecord, Box<dyn Error>> {
    Ok(initialize_observational_memory(
        pool,
        InitializeInput {
            id: "R1",
            now_ms: 1_000,
            scope: "thread",
            thread_id: Some(THREAD),
            resource_id: RESOURCE,
            config: &json!({}),
            observed_timezone: None,
        },
    )
    .await?)
}

async fn head(pool: &PgPool) -> Result<ObservationalMemoryRecord, Box<dyn Error>> {
    get_observational_memory(pool, Some(THREAD), RESOURCE)
        .await?
        .ok_or_else(|| io::Error::other("no live record").into())
}

#[tokio::test]
async fn applies_on_the_live_origin_without_recomposing() -> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        let r1 = init_r1(&pool).await?;
        let calls = Cell::new(0_usize);
        let recompose = async |_head: &ObservationalMemoryRecord| {
            calls.set(calls.get() + 1);
            Ok::<ProcessedObservations<'static>, String>(processed("unused", &[]))
        };
        let outcome = commit_to_head(
            &pool,
            &FixedClock(2_000),
            r1.clone(),
            String::new(),
            processed("obs-1", &["m1"]),
            &ids(&["m1"]),
            recompose,
        )
        .await?;
        let HeadCommit::Applied { record, .. } = outcome else {
            return Err(io::Error::other("expected Applied").into());
        };
        let stored = head(&pool).await?;
        assert_eq!(record.id, "R1");
        assert_eq!(stored.active_observations, "obs-1");
        assert_eq!(stored.observed_message_ids, Some(json!(["m1"])));
        assert_eq!(calls.get(), 0);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn recomposes_against_the_newer_generation_when_the_origin_is_superseded()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        let r1 = init_r1(&pool).await?;
        let r2 = create_reflection_generation(
            &pool,
            ReflectionInput {
                current_record: &r1,
                reflection: "reflected",
                token_count: 5,
                new_record_id: "R2",
            },
            &FixedClock(3_000),
        )
        .await?;
        let seen = RefCell::new(Vec::<String>::new());
        let recompose = async |head: &ObservationalMemoryRecord| {
            seen.borrow_mut().push(head.id.clone());
            Ok::<ProcessedObservations<'static>, String>(processed(
                &format!("recomposed over {}", head.active_observations),
                &["m2"],
            ))
        };
        let outcome = commit_to_head(
            &pool,
            &FixedClock(4_000),
            r1,
            String::new(),
            processed("stale", &["m2"]),
            &ids(&["m2"]),
            recompose,
        )
        .await?;
        let HeadCommit::Applied { record, .. } = outcome else {
            return Err(io::Error::other("expected Applied").into());
        };
        let stored = head(&pool).await?;
        assert_eq!(record.id, r2.id);
        assert_eq!(*seen.borrow(), vec![r2.id.clone()]);
        assert_eq!(
            stored.active_observations,
            format!("recomposed over {}", r2.active_observations)
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn reports_already_covered_when_the_head_observed_every_message() -> Result<(), Box<dyn Error>>
{
    with_database(|pool| async move {
        let r1 = init_r1(&pool).await?;
        let r2 = create_reflection_generation(
            &pool,
            ReflectionInput {
                current_record: &r1,
                reflection: "reflected",
                token_count: 5,
                new_record_id: "R2",
            },
            &FixedClock(3_000),
        )
        .await?;
        commit_active_observations(
            &pool,
            CommitInput {
                id: &r2.id,
                observations: "obs-r2",
                token_count: 7.0,
                last_observed_at_ms: 4_000,
                expected_active_observations: None,
                observed_message_ids: Some(&json!(["m1", "m2"])),
            },
            &FixedClock(4_000),
        )
        .await?;
        let calls = Cell::new(0_usize);
        let recompose = async |_head: &ObservationalMemoryRecord| {
            calls.set(calls.get() + 1);
            Ok::<ProcessedObservations<'static>, String>(processed("unused", &[]))
        };
        let outcome = commit_to_head(
            &pool,
            &FixedClock(5_000),
            r1,
            String::new(),
            processed("duplicate", &["m1"]),
            &ids(&["m1"]),
            recompose,
        )
        .await?;
        let HeadCommit::AlreadyCovered { record, .. } = outcome else {
            return Err(io::Error::other("expected AlreadyCovered").into());
        };
        let stored = head(&pool).await?;
        assert_eq!(record.id, r2.id);
        assert_eq!(stored.active_observations, "obs-r2");
        assert_eq!(calls.get(), 0);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn recomposes_when_the_same_generation_changed_under_the_cycle() -> Result<(), Box<dyn Error>>
{
    with_database(|pool| async move {
        let r1 = init_r1(&pool).await?;
        commit_active_observations(
            &pool,
            CommitInput {
                id: &r1.id,
                observations: "obs-x",
                token_count: 3.0,
                last_observed_at_ms: 1_500,
                expected_active_observations: None,
                observed_message_ids: None,
            },
            &FixedClock(1_500),
        )
        .await?;
        let recompose = async |head: &ObservationalMemoryRecord| {
            Ok::<ProcessedObservations<'static>, String>(processed(
                &format!("{} + m3", head.active_observations),
                &["m3"],
            ))
        };
        let outcome = commit_to_head(
            &pool,
            &FixedClock(2_000),
            r1.clone(),
            String::new(),
            processed("stale", &["m3"]),
            &ids(&["m3"]),
            recompose,
        )
        .await?;
        let HeadCommit::Applied { record, .. } = outcome else {
            return Err(io::Error::other("expected Applied").into());
        };
        let stored = head(&pool).await?;
        assert_eq!(record.id, "R1");
        assert_eq!(stored.active_observations, "obs-x + m3");
        assert_eq!(stored.observed_message_ids, Some(json!(["m3"])));
        Ok(())
    })
    .await
}

#[tokio::test]
async fn reports_no_live_head_when_the_lineage_was_cleared() -> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        let r1 = init_r1(&pool).await?;
        clear_observational_memory(&pool, Some(THREAD), RESOURCE).await?;
        let recompose = async |_head: &ObservationalMemoryRecord| {
            Ok::<ProcessedObservations<'static>, String>(processed("unused", &[]))
        };
        let outcome = commit_to_head(
            &pool,
            &FixedClock(2_000),
            r1,
            String::new(),
            processed("orphan", &["m1"]),
            &ids(&["m1"]),
            recompose,
        )
        .await?;
        assert!(matches!(outcome, HeadCommit::NoLiveHead));
        Ok(())
    })
    .await
}

fn vector(scenario: &str) -> Result<Value, Box<dyn Error>> {
    let all: Value = serde_json::from_str(include_str!(
        "fixtures/persist-head-retry-dist-vectors.json"
    ))?;
    all["vectors"]
        .as_array()
        .and_then(|vectors| vectors.iter().find(|vector| vector["scenario"] == scenario))
        .cloned()
        .ok_or_else(|| {
            io::Error::other(format!("scenario {scenario} missing from dist vectors")).into()
        })
}

fn group(id: &str, range: &str, content: &str) -> ObservationGroup {
    ObservationGroup {
        id: id.to_owned(),
        range: range.to_owned(),
        kind: None,
        content: content.to_owned(),
    }
}

#[tokio::test]
async fn head_moved_retry_carries_the_recomposed_group_title_and_extracted()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        let expected = vector("head-moved-recomposes")?;
        let expected_text = expected["processedObservations"]
            .as_str()
            .ok_or_else(|| io::Error::other("processedObservations"))?
            .to_owned();
        let group_id = expected["newObservationGroupId"]
            .as_str()
            .ok_or_else(|| io::Error::other("newObservationGroupId"))?
            .to_owned();
        let r1 = init_r1(&pool).await?;
        commit_active_observations(
            &pool,
            CommitInput {
                id: &r1.id,
                observations: "obs-x",
                token_count: 3.0,
                last_observed_at_ms: 1_500,
                expected_active_observations: None,
                observed_message_ids: None,
            },
            &FixedClock(1_500),
        )
        .await?;
        let stale = ProcessedObservations {
            new_observation_group: Some(group("stale-group", "m0", "stale")),
            thread_title: Some("stale title".to_owned()),
            extracted_values: vec![("stale".to_owned(), "stale".to_owned())],
            ..processed("stale", &["m1", "m2"])
        };
        let recompose = async |_head: &ObservationalMemoryRecord| {
            Ok::<ProcessedObservations<'static>, String>(ProcessedObservations {
                new_observation_group: Some(group(&group_id, "m1:m2", "* 🙂 observed\n* b")),
                thread_title: Some("Queue triage".to_owned()),
                extracted_values: Vec::new(),
                ..processed(&expected_text, &["m1", "m2"])
            })
        };
        let outcome = commit_to_head(
            &pool,
            &FixedClock(4_000),
            r1.clone(),
            String::new(),
            stale,
            &ids(&["m1", "m2"]),
            recompose,
        )
        .await?;
        let HeadCommit::Applied { processed, .. } = outcome else {
            return Err(io::Error::other("expected Applied").into());
        };
        let stored = head(&pool).await?;
        assert_eq!(
            processed.composed.observations,
            expected["processedObservations"]
                .as_str()
                .unwrap_or_default()
        );
        assert_eq!(
            processed
                .new_observation_group
                .as_ref()
                .map(|group| group.id.as_str()),
            expected["newObservationGroupId"].as_str()
        );
        assert_eq!(
            processed.thread_title.as_deref(),
            expected["threadTitle"].as_str()
        );
        assert!(processed.extracted_values.is_empty());
        assert_eq!(
            stored.active_observations,
            expected["processedObservations"]
                .as_str()
                .unwrap_or_default()
        );
        assert_eq!(
            stored.observed_message_ids,
            Some(expected["observedMessageIds"].clone())
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn already_covered_retry_drops_the_group_and_keeps_head_observations()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        let expected = vector("already-covered-skips-thread-patch")?;
        let r1 = init_r1(&pool).await?;
        commit_active_observations(
            &pool,
            CommitInput {
                id: &r1.id,
                observations: "* other",
                token_count: 3.0,
                last_observed_at_ms: 1_500,
                expected_active_observations: None,
                observed_message_ids: Some(&json!(["m1", "m2"])),
            },
            &FixedClock(1_500),
        )
        .await?;
        let stale = ProcessedObservations {
            new_observation_group: Some(group("stale-group", "m1:m2", "stale")),
            thread_title: Some("stale title".to_owned()),
            ..processed("stale", &["m1", "m2"])
        };
        let recompose = async |_head: &ObservationalMemoryRecord| {
            Err::<ProcessedObservations<'static>, String>(
                "recompose must not run when the head covers the cycle".to_owned(),
            )
        };
        let outcome = commit_to_head(
            &pool,
            &FixedClock(4_000),
            r1,
            String::new(),
            stale,
            &ids(&["m1", "m2"]),
            recompose,
        )
        .await?;
        let HeadCommit::AlreadyCovered { processed, record } = outcome else {
            return Err(io::Error::other("expected AlreadyCovered").into());
        };
        assert!(processed.new_observation_group.is_none());
        assert_eq!(
            Some(processed.composed.observations.as_str()),
            expected["processedObservations"].as_str()
        );
        assert!(expected["newObservationGroupId"].is_null());
        assert_eq!(record.active_observations, "* other");
        Ok(())
    })
    .await
}
