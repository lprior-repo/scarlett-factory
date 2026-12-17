use super::*;
use super::super::{Effects, PendingHandler, PendingStartDisposition, Runtime};
use factory_run_start::kickoff::kickoff_run_id;
use mastra_pg::factory_dispatch_leases::{LeaseClaim, claim_pending_starts_for_org};
use scarlett_events_rs::{FailureClass, Usage};
use serde_json::{Value, json};
use std::time::Duration;

const ID: &str = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde78";
const FIRST: &str = "factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1";
const OWNER: &str = "factory:74a08ae6-55bf-46e7-9ae7-9368f161444a:5d76402c-53a6-491a-82ec-0455d9f411c3";
const NEW_OWNER: &str = "factory:74a08ae6-55bf-46e7-9ae7-9368f161444a:71ac93e8-b8bd-4207-901e-da7ece75f047";
const STARTED: i64 = 1_797_210_000_000;
const ENDED: i64 = STARTED + 11;
const RESUMED: i64 = ENDED + 9;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

struct Fixture {
    pool: PgPool,
    record: PendingStart,
    _database: replay_db_rs::ReplayDb,
}

impl Fixture {
    async fn start() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&database.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        scarlett_events_rs::ensure_schema(&pool).await?;
        sqlx::query(
            "INSERT INTO factory_pending_starts
             (id, org_id, factory_project_id, binding_id, kickoff_key, message, status,
              attempts, available_at, lease_owner, lease_expires_at, created_at, updated_at)
             VALUES ($1::uuid, 'local', 'p1', 'b1', 'decision-kickoff', 'execute', 'leased',
                     1, now(), $2, now() + interval '1 minute', now(), now())",
        )
        .bind(ID)
        .bind(OWNER)
        .execute(&pool)
        .await?;
        let record = PendingStart {
            id: ID.into(),
            org_id: "local".into(),
            factory_project_id: "p1".into(),
            binding_id: "b1".into(),
            message: Some("execute".into()),
            kickoff_key: "decision-kickoff".into(),
            attempts: 1,
        };
        let fixture = Self { _database: database, pool, record };
        fixture.attempt(OWNER).open(&fixture.pool, &fixture.run(), STARTED).await?;
        Ok(fixture)
    }

    fn attempt<'a>(&'a self, owner: &'a str) -> Attempt<'a> {
        Attempt { record: &self.record, owner }
    }

    fn run(&self) -> FactoryOpenRun {
        FactoryOpenRun {
            kickoff_id: kickoff_run_id(ID, self.record.attempts),
            binding_id: "b1".into(),
            role: "build".into(),
            started_by: "local".into(),
            org_id: "local".into(),
            factory_project_id: "p1".into(),
            work_item_id: "work1".into(),
            work_item_name: None,
            session_id: "session1".into(),
            thread_id: "thread1".into(),
            branch: "main".into(),
            owner_id: Some(OWNER.into()),
            heartbeat_at: Some(STARTED),
            started_at: Some(STARTED),
        }
    }

    async fn stage(&self, end: RunEnd<'_>) -> TestResult {
        self.attempt(OWNER)
            .stage_completion(&self.pool, FIRST, ENDED, &end)
            .await?
            .commit()
            .await?;
        Ok(())
    }

    async fn claim(&mut self, attempt: i32) -> TestResult {
        sqlx::query("UPDATE factory_pending_starts SET lease_owner=$1, attempts=$2, status='leased',
                     lease_expires_at=clock_timestamp() + interval '1 minute' WHERE id=$3::uuid")
            .bind(NEW_OWNER)
            .bind(attempt)
            .bind(ID)
            .execute(&self.pool)
            .await?;
        self.record.attempts = i64::from(attempt);
        Ok(())
    }

    async fn recover(&self, owner: &str) -> Result<Recovery, Error> {
        let (tx, result) = self.attempt(owner).resume(&self.pool, RESUMED).await?;
        tx.commit().await?;
        Ok(result.map_or(Recovery::Start, |state| state.next()))
    }

    async fn pending(&self) -> Result<(String, i32, Option<String>), sqlx::Error> {
        sqlx::query_as("SELECT status, attempts, lease_owner FROM factory_pending_starts WHERE id=$1::uuid")
            .bind(ID).fetch_one(&self.pool).await
    }

    async fn stored(&self) -> Result<(Value, Vec<Value>, bool), sqlx::Error> {
        sqlx::query_as(
            "SELECT jsonb_build_array(owner_id, end_reason, ended_at, closed_at),
                ARRAY(SELECT jsonb_build_array(idem_key, attempt, org_id, factory_project_id,
                             work_item_id, role, (extract(epoch FROM at)*1000)::bigint,
                             outcome, model, tokens, cost_usd::float8, failure_class)
                      FROM scarlett.event WHERE run_id=$1 AND kind='run_end' ORDER BY id),
                EXISTS (SELECT 1 FROM scarlett.kickoff_completion WHERE run_id=$1)
             FROM factory_open_runs WHERE kickoff_id=$1",
        )
        .bind(FIRST)
        .fetch_one(&self.pool)
        .await
    }
}

#[tokio::test]
async fn kickoff_settlement_rolls_back_audit_failure_and_retries_original_completion() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.stage(RunEnd {
        model: Some("fixture-model"),
        usage: Some(Usage { tokens: Some(37), cost_usd: Some(0.125) }),
        ..bare_end(RunOutcome::Complete)
    }).await?;
    sqlx::query("ALTER TABLE scarlett.event ADD CONSTRAINT reject_run_end CHECK(kind <> 'run_end')")
        .execute(&fixture.pool).await?;
    let err = fixture.recover(OWNER).await.unwrap_err();
    assert!(matches!(&err, Error::Audit(EventError::Store(sqlx::Error::Database(db))) if db.constraint() == Some("reject_run_end")));
    assert_eq!(fixture.stored().await?, (json!([OWNER,null,null,null]), vec![], true));

    sqlx::query("ALTER TABLE scarlett.event DROP CONSTRAINT reject_run_end").execute(&fixture.pool).await?;
    fixture.claim(1).await?;
    let source = Recovery::Complete(FIRST.into());
    assert_eq!(fixture.recover(NEW_OWNER).await?, source);
    fixture.claim(99).await?;
    assert_eq!(fixture.recover(NEW_OWNER).await?, source);
    assert_eq!(fixture.stored().await?, (
        json!([OWNER,"complete",ENDED,ENDED]),
        vec![json!(["run:factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1:end",
             1,"local","p1","work1","build",ENDED,"complete","fixture-model",37,0.125,null])],
        false,
    ));
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM factory_open_runs").fetch_one(&fixture.pool).await?, 1);
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_releases_its_claim_lock_if_the_audit_table_is_blocked() -> TestResult {
    let fixture = Fixture::start().await?;
    fixture.stage(bare_end(RunOutcome::Complete)).await?;
    let mut blocker = fixture.pool.begin().await?;
    sqlx::query("LOCK TABLE scarlett.event IN SHARE MODE").execute(&mut *blocker).await?;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        fixture.recover(OWNER),
    ).await?;
    assert!(matches!(result, Err(Error::Audit(EventError::Store(sqlx::Error::Database(db))))
        if db.code().as_deref() == Some("55P03")));
    let store = factory_dispatcher::pending_store::PgPendingStartStore {
        pool: fixture.pool.clone(), owner_id: OWNER.into(),
    };
    let now = chrono::Utc::now().timestamp_millis();
    assert!(store.renew(&fixture.record, now + 30_000).await?);
    assert_eq!(fixture.stored().await?, (json!([OWNER, null, null, null]), vec![], true));
    blocker.rollback().await?;
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Complete(FIRST.into()));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_rejects_stale_pending_lease_and_changed_run_owner() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let end = bare_end(RunOutcome::Complete);
    fixture.stage(end).await?;
    fixture.stage(end).await?;
    fixture.claim(1).await?;
    let mut stale_record = fixture.record.clone();
    stale_record.attempts = 1;
    let stale = Attempt { record: &stale_record, owner: OWNER };
    assert!(matches!(stale.resume(&fixture.pool, RESUMED).await, Err(Error::OwnershipLost)));
    assert!(matches!(stale.stage_completion(&fixture.pool, FIRST, ENDED, &end).await, Err(Error::OwnershipLost)));
    assert_eq!(fixture.stored().await?, (json!([OWNER,null,null,null]), vec![], true));
    sqlx::query("UPDATE factory_open_runs SET owner_id='replaced' WHERE kickoff_id=$1")
        .bind(FIRST).execute(&fixture.pool).await?;
    assert!(matches!(fixture.recover(NEW_OWNER).await, Err(Error::OwnershipLost)));
    assert_eq!(fixture.stored().await?, (json!(["replaced",null,null,null]), vec![], true));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_preserves_legacy_rows_and_preserves_existing_audit() -> TestResult {
    let mut fixture = Fixture::start().await?;
    sqlx::query("UPDATE factory_open_runs SET end_reason='complete', ended_at=$2 WHERE kickoff_id=$1")
        .bind(FIRST).bind(ENDED).execute(&fixture.pool).await?;
    let mut historical = fixture.run();
    historical.kickoff_id = "different-kickoff".into();
    historical.owner_id = None;
    assert!(runs::open(&fixture.pool, &historical, 1).await?);
    sqlx::query("UPDATE factory_open_runs SET end_reason='aborted', ended_at=2, closed_at=3 WHERE kickoff_id='different-kickoff'")
        .execute(&fixture.pool).await?;
    fixture.claim(2).await?;
    assert_eq!(fixture.recover(NEW_OWNER).await?, Recovery::Complete(FIRST.into()));
    assert_eq!(fixture.stored().await?, (
        json!([OWNER,"complete",ENDED,RESUMED]),
        vec![json!(["run:factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1:end",
             1,"local","p1","work1","build",ENDED,"complete",null,null,null,null])],
        false,
    ));
    let snapshot = fixture.stored().await?;
    sqlx::query("ALTER TABLE scarlett.event ADD CONSTRAINT reject_inserted_model CHECK (model IS NOT NULL) NOT VALID")
        .execute(&fixture.pool).await?;
    assert_eq!(fixture.recover(NEW_OWNER).await?, Recovery::Complete(FIRST.into()));
    assert_eq!(fixture.stored().await?, snapshot);
    assert_eq!(sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_array(owner_id, end_reason, ended_at, closed_at)
         FROM factory_open_runs WHERE kickoff_id='different-kickoff'",
    ).fetch_one(&fixture.pool).await?, json!([null,"aborted",2,3]));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_leaves_unknown_legacy_end_untouched() -> TestResult {
    let mut fixture = Fixture::start().await?;
    sqlx::query("UPDATE factory_open_runs SET end_reason='aborted', ended_at=$2 WHERE kickoff_id=$1")
        .bind(FIRST)
        .bind(ENDED)
        .execute(&fixture.pool)
        .await?;
    fixture.claim(2).await?;
    assert_eq!(fixture.recover(NEW_OWNER).await?, Recovery::Settled);
    assert_eq!(fixture.pending().await?, ("failed".into(), 1, None));
    assert_eq!(fixture.stored().await?, (json!([OWNER, "aborted", ENDED, null]), vec![], false));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_does_not_relaunch_an_open_attempt_with_unknown_outcome() -> TestResult {
    let fixture = Fixture::start().await?;
    sqlx::query("UPDATE factory_pending_starts SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id=$1::uuid")
        .bind(ID).execute(&fixture.pool).await?;
    let now = chrono::Utc::now().timestamp_millis();
    let claim = LeaseClaim {
        owner_id: "factory:74a08ae6-55bf-46e7-9ae7-9368f161444a",
        now_ms: now,
        lease_expires_at_ms: now + 30_000,
        limit: 1,
    };
    let rows = claim_pending_starts_for_org(&fixture.pool, claim, "local").await?;
    let row = rows.first().ok_or("expired claim was not recovered")?;
    let owner = row.lease_owner.as_deref().ok_or("claim has no owner")?;
    assert_ne!(owner, OWNER);
    assert_eq!(row.attempts, 1);
    let store = factory_dispatcher::pending_store::PgPendingStartStore {
        pool: fixture.pool.clone(), owner_id: OWNER.into(),
    };
    assert!(!store.renew(&fixture.record, now + 30_000).await?);
    assert!(!store.complete_claim(&fixture.record).await?);
    assert!(!store.defer(&fixture.record, now).await?);
    assert!(!store.settle_failure(
        &fixture.record, &factory_run_start::StartError::unknown("stale"), now,
    ).await.map_err(|error| format!("{error:?}"))?);
    let (_stop, shutdown) = tokio::sync::watch::channel(false);
    let effects = Effects {
        runtime: Runtime::new(fixture.pool.clone(), shutdown),
        storage: crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&fixture._database.url()),
        feed: Default::default(),
        owner: claim.owner_id.to_owned(),
    };
    let result = effects.run(fixture.record.clone(), owner).await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(result, PendingStartDisposition::Settled);
    assert_eq!(fixture.pending().await?, ("failed".into(), 1, None));
    let (run, ends, has_receipt) = fixture.stored().await?;
    assert_eq!(run[0], OWNER);
    assert!(run[1].is_null() && run[2].is_null());
    assert!(run[3].as_i64().is_some());
    assert!(ends.is_empty());
    assert!(!has_receipt);
    assert!(claim_pending_starts_for_org(&fixture.pool, claim, "local").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_leaves_matching_ownerless_completion_unchanged() -> TestResult {
    let mut fixture = Fixture::start().await?;
    sqlx::query("UPDATE factory_open_runs SET owner_id=NULL, end_reason='complete', ended_at=$2 WHERE kickoff_id=$1")
        .bind(FIRST).bind(ENDED).execute(&fixture.pool).await?;
    fixture.claim(2).await?;
    assert_eq!(fixture.recover(NEW_OWNER).await?, Recovery::LegacyComplete);
    assert_eq!(fixture.stored().await?, (json!([null, "complete", ENDED, null]), vec![], false));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_keeps_receipt_if_the_caller_rolls_back_the_transaction() -> TestResult {
    let fixture = Fixture::start().await?;
    fixture.stage(bare_end(RunOutcome::Complete)).await?;
    let (tx, settlement) = fixture.attempt(OWNER).resume(&fixture.pool, RESUMED).await?;
    assert!(matches!(
        settlement,
        Some(PendingSettlement { run, attempt: 1, completion: Some(completion), .. })
            if run.kickoff_id == FIRST && completion.at_ms == ENDED
    ));
    assert_eq!(fixture.stored().await?, (json!([OWNER, null, null, null]), vec![], true));
    tx.rollback().await?;
    assert_eq!(fixture.stored().await?, (json!([OWNER, null, null, null]), vec![], true));
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Complete(FIRST.into()));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_publishes_terminal_failure_using_the_recovered_run_attempt() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let fifth = kickoff_run_id(ID, 5);
    fixture.claim(5).await?;
    let mut run = fixture.run();
    run.owner_id = Some(NEW_OWNER.into());
    fixture.attempt(NEW_OWNER).open(&fixture.pool, &run, STARTED).await?;
    fixture.attempt(NEW_OWNER).stage_completion(&fixture.pool, &fifth, ENDED, &bare_end(RunOutcome::Error)).await?.commit().await?;
    fixture.claim(6).await?;
    let (tx, state) = fixture.attempt(NEW_OWNER).resume(&fixture.pool, RESUMED).await?;
    assert_eq!(state.map(|state| (state.attempt, state.next())), Some((5, Recovery::Settled)));
    assert_eq!(fixture.pending().await?, ("leased".into(), 6, Some(NEW_OWNER.into())));
    tx.rollback().await?;
    assert_eq!(fixture.pending().await?, ("leased".into(), 6, Some(NEW_OWNER.into())));
    assert_eq!(fixture.recover(NEW_OWNER).await?, Recovery::Settled);
    assert_eq!(fixture.pending().await?, ("failed".into(), 5, None));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_retries_statement_timeout_inside_the_owned_claim() -> TestResult {
    let fixture = Fixture::start().await?;
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION scarlett.slow_once() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF (SELECT set_config('scarlett.test_slept', 'on', false)) IS DISTINCT FROM 'on' THEN
                 PERFORM pg_sleep(4);
             END IF;
             RETURN NEW;
         END;
         $$;
         CREATE TRIGGER slow_once BEFORE INSERT ON scarlett.kickoff_completion
         FOR EACH ROW EXECUTE FUNCTION scarlett.slow_once()",
    )
    .execute(&fixture.pool)
    .await?;
    let meter = super::super::TurnMeter::default();
    let end = super::super::metered_end(&meter, false);
    let attempt = fixture.attempt(OWNER);
    let result = super::super::persist_kickoff_completion(
        &attempt, &fixture.pool, &fixture.run(), ENDED, &end, &meter,
    )
    .await;
    assert!(matches!(result, Ok(())), "{result:?}");
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Complete(FIRST.to_owned()));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_retries_lock_timeout_inside_the_owned_claim() -> TestResult {
    let fixture = Fixture::start().await?;
    let mut blocker = fixture.pool.acquire().await?;
    sqlx::query("BEGIN").execute(&mut *blocker).await?;
    sqlx::query("LOCK TABLE scarlett.kickoff_completion IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await?;
    let releaser = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1100)).await;
        sqlx::query("COMMIT").execute(&mut *blocker).await?;
        Ok::<_, sqlx::Error>(())
    });
    let meter = super::super::TurnMeter::default();
    let end = super::super::metered_end(&meter, false);
    let attempt = fixture.attempt(OWNER);
    let result = super::super::persist_kickoff_completion(
        &attempt, &fixture.pool, &fixture.run(), ENDED, &end, &meter,
    )
    .await;
    releaser.await??;
    assert!(matches!(result, Ok(())), "{result:?}");
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Complete(FIRST.to_owned()));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_classifies_transient_database_failures_for_retry() -> TestResult {
    let fixture = Fixture::start().await?;
    let mut blocker = fixture.pool.acquire().await?;
    sqlx::query("BEGIN").execute(&mut *blocker).await?;
    sqlx::query("LOCK TABLE scarlett.kickoff_completion IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await?;
    let mut locked_conn = fixture.pool.acquire().await?;
    sqlx::query("SET lock_timeout = '500ms'").execute(&mut *locked_conn).await?;
    let locked = sqlx::query(
        "INSERT INTO scarlett.kickoff_completion (run_id, owner_id, at_ms, outcome)
         VALUES ('lock-probe', 'local', 0, 'complete')",
    )
    .execute(&mut *locked_conn)
    .await
    .unwrap_err();
    sqlx::query("COMMIT").execute(&mut *blocker).await?;
    assert!(super::super::retryable_receipt_write(&Error::Database(locked)));
    let mut timed_conn = fixture.pool.acquire().await?;
    sqlx::query("SET statement_timeout = '500ms'").execute(&mut *timed_conn).await?;
    let timed_out = sqlx::query("SELECT pg_sleep(3)")
        .execute(&mut *timed_conn)
        .await
        .unwrap_err();
    assert!(super::super::retryable_receipt_write(&Error::Database(timed_out)));
    let fatal = sqlx::query("SELECT 1/0").fetch_one(&fixture.pool).await.unwrap_err();
    assert!(!super::super::retryable_receipt_write(&Error::Database(fatal)));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_cascades_staged_telemetry_when_receipt_is_deleted() -> TestResult {
    let fixture = Fixture::start().await?;
    let meter = super::super::TurnMeter::default();
    let end = super::super::metered_end(&meter, false);
    fixture.stage(end).await?;
    sqlx::query(
        "INSERT INTO scarlett.kickoff_completion_telemetry
            (run_id, org_id, factory_project_id, attempt, at_ms, evidence)
         VALUES ($1, 'local', 'p1', 1, $2, '{\"calls\":[],\"incomplete\":false}'::jsonb)",
    )
    .bind(FIRST)
    .bind(ENDED)
    .execute(&fixture.pool)
    .await?;
    sqlx::query("DELETE FROM scarlett.kickoff_completion WHERE run_id = $1")
        .bind(FIRST)
        .execute(&fixture.pool)
        .await?;
    let staged: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett.kickoff_completion_telemetry WHERE run_id = $1",
    )
    .bind(FIRST)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(staged, 0);
    Ok(())
}

#[tokio::test]
async fn kickoff_telemetry_drain_preserves_flag_off_evidence_and_emits_when_enabled() -> TestResult {
    let fixture = Fixture::start().await?;
    crate::units::observability_store::install(&fixture.pool).await?;
    let meter = super::super::TurnMeter::default();
    let end = super::super::metered_end(&meter, false);
    fixture.stage(end).await?;
    let evidence = json!({
        "calls": [{
            "started_at_ms": STARTED, "ended_at_ms": ENDED, "provider": "openai", "model": null,
            "input_tokens": 13, "output_tokens": 7, "cache_read_tokens": 5, "reasoning_tokens": 2,
            "price": null,
        }],
        "incomplete": false,
    });
    sqlx::query(
        "INSERT INTO scarlett.kickoff_completion_telemetry
            (run_id, org_id, factory_project_id, attempt, at_ms, evidence)
         VALUES ($1, 'local', 'p1', 1, $2, $3)",
    )
    .bind(FIRST)
    .bind(ENDED)
    .bind(sqlx::types::Json(&evidence))
    .execute(&fixture.pool)
    .await?;
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Complete(FIRST.to_owned()));
    let sidecar_left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett.kickoff_completion_telemetry WHERE run_id = $1",
    )
    .bind(FIRST)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(sidecar_left, 0);
    sqlx::query(
        "INSERT INTO scarlett.kickoff_telemetry_drain
            (run_id, org_id, factory_project_id, attempt, at_ms, evidence, outcome)
         VALUES ('drain-probe', 'local', 'p1', 1, $1, $2, 'error')",
    )
    .bind(RESUMED)
    .bind(sqlx::types::Json(&evidence))
    .execute(&fixture.pool)
    .await?;
    sqlx::query(
        "INSERT INTO scarlett.kickoff_completion (run_id, owner_id, at_ms, outcome)
         VALUES ('drain-probe', 'local', $1, 'error')",
    )
    .bind(RESUMED)
    .execute(&fixture.pool)
    .await?;
    sqlx::query("DELETE FROM scarlett.kickoff_completion WHERE run_id = 'drain-probe'")
        .execute(&fixture.pool)
        .await?;
    let preserved: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scarlett.kickoff_telemetry_drain")
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(preserved, 2);
    assert_eq!(super::super::telemetry_settlement::drain(&fixture.pool, false).await?, 0);
    let preserved: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scarlett.kickoff_telemetry_drain")
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(preserved, 2);
    assert_eq!(super::super::telemetry_settlement::drain(&fixture.pool, true).await?, 2);
    let spans: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.mastra_ai_spans WHERE \"serviceName\" = 'scarlett'",
    )
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(spans, 4);
    let metrics: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_observability_events WHERE kind = 'metric'",
    )
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(metrics, 8);
    let drained: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scarlett.kickoff_telemetry_drain")
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(drained, 0);
    assert_eq!(super::super::telemetry_settlement::drain(&fixture.pool, true).await?, 0);
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_distinguishes_current_provider_failure_from_next_attempt() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.stage(RunEnd {
        failure: Some(FailureClass::EnvFailure),
        ..bare_end(RunOutcome::Error)
    }).await?;
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Settled);
    assert_eq!(fixture.pending().await?, ("retry".into(), 1, None));
    fixture.claim(2).await?;
    assert_eq!(fixture.recover(NEW_OWNER).await?, Recovery::Start);
    assert_eq!(fixture.stored().await?, (
        json!([OWNER,"error",ENDED,ENDED]),
        vec![json!(["run:factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1:end",
             1,"local","p1","work1","build",ENDED,"error",null,null,null,"env_failure"])],
        false,
    ));
    Ok(())
}
