use super::*;
use factory_run_start::kickoff::kickoff_run_id;
use scarlett_events_rs::{FailureClass, Usage};
use serde_json::{Value, json};

const ID: &str = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde78";
const FIRST: &str = "factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1";
const OWNER: &str = "factory:old";
const NEW_OWNER: &str = "factory:new";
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
        sqlx::query("UPDATE factory_pending_starts SET lease_owner=$1, attempts=$2 WHERE id=$3::uuid")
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
        Ok(result.map_or(Recovery::Start, |state| state.next(self.record.attempts)))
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
async fn kickoff_settlement_rejects_stale_pending_lease_and_changed_run_owner() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let end = bare_end(RunOutcome::Complete);
    fixture.stage(end).await?;
    fixture.stage(end).await?;
    fixture.claim(2).await?;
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
    assert_eq!(fixture.recover(NEW_OWNER).await?, Recovery::Start);
    assert_eq!(fixture.stored().await?, (json!([OWNER, "aborted", ENDED, null]), vec![], false));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_interrupts_only_an_unfinished_prior_dispatch_attempt() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.claim(2).await?;
    assert_eq!(fixture.recover(NEW_OWNER).await?, Recovery::Start);
    assert_eq!(fixture.stored().await?, (
        json!([OWNER, "interrupted", RESUMED, RESUMED]),
        vec![json!(["run:factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1:end",
             1,"local","p1","work1","build",RESUMED,"interrupted",null,null,null,null])],
        false,
    ));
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
async fn kickoff_settlement_distinguishes_current_provider_failure_from_next_attempt() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.stage(RunEnd {
        failure: Some(FailureClass::EnvFailure),
        ..bare_end(RunOutcome::Error)
    }).await?;
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Failed);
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
