use super::super::super::publication_receipt::{Finding, Finish, Probe, Receipt};
use super::super::{Effects, PendingHandler, PendingStartDisposition, Runtime};
use super::*;

fn mid_audit() -> scarlett_runtime::events::run::RouteAudit {
    scarlett_runtime::events::run::RouteAudit {
        variant: scarlett_runtime::fleet_config::RouteTier::Escalated,
        tier: Some(scarlett_runtime::fleet_config::StationTier::Mid),
        model: "gpt-5.6-luna".into(), reason: "Cheap attempt limit reached", failed_tries: 3, cheap_limit: 3,
    }
}
use crate::units::ProjectReads;
use std::future::Future;
use std::pin::Pin;
use scarlett_core::failure::FailureClass;
use scarlett_runtime::events::Usage;
use scarlett_runtime::pg::factory_dispatch_leases::{LeaseClaim, claim_pending_starts_for_org};
use scarlett_runtime::run_start::kickoff::kickoff_run_id;
use scarlett_runtime::run_start::session::RunBinding;
use serde_json::{Value, json};

#[path = "dispatch-retry-evidence-tests.rs"]
mod retry_tests;

const ID: &str = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde78";
const BINDING: &str = "3dc042b1-5d1d-4bd0-8ca1-ffdee9a38451";
const FIRST: &str = "factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1";
const WORKER: &str = "74a08ae6-55bf-46e7-9ae7-9368f161444a";
const OWNER: &str =
    "factory:74a08ae6-55bf-46e7-9ae7-9368f161444a:1:1:00000000-0000-4000-8000-000000000001";
const STARTED: i64 = 1_797_210_000_000;
const ENDED: i64 = STARTED + 11;
const RESUMED: i64 = ENDED + 9;

fn owner_token(attempt: i32, generation: i64) -> String {
    format!("factory:{WORKER}:{attempt}:{generation}:00000000-0000-4000-8000-{generation:012x}")
}

const REVISION: &str = "1111111111111111111111111111111111111111";
const TREE: &str = "2222222222222222222222222222222222222222";
const PARENT: &str = "4444444444444444444444444444444444444444";
const OBJECTS: [u8; 4] = [1, 2, 3, 4];
const VERIFIER: &str = "fixture-verifier";
const ENROLLMENT: uuid::Uuid = uuid::Uuid::from_u128(1);

fn publication_effect() -> scarlett_runtime::flow::store::effect_receipt::Effect {
    scarlett_runtime::flow::store::effect_receipt::Effect {
        org_id: "local".into(),
        project_id: "p1".into(),
        repository_id: Some("repo1".into()),
        remote: "https://git.example/repo.git".into(),
        target: "refs/heads/candidate".into(),
        revision: REVISION.into(),
    }
}

fn sealed(
    effect: scarlett_runtime::flow::store::effect_receipt::Effect,
    protected_effect_id: Option<&str>,
) -> scarlett_runtime::run_start::checkout::SealedPublication {
    scarlett_runtime::run_start::checkout::SealedPublication {
        effect,
        tree: TREE.into(),
        parent: PARENT.into(),
        protected_effect_id: protected_effect_id.map(str::to_owned),
        verifier_enrollment: ENROLLMENT,
        trial_verification: None,
        objects: OBJECTS.to_vec(),
    }
}

fn published(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async { Finding::Published })
}

fn retry(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async { Finding::Retry })
}

fn finish(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async { Finding::Finish })
}

fn conflicting(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async { Finding::Conflict })
}

fn finished(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async { Finding::Published })
}

fn finish_retry(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async { Finding::Retry })
}

fn finish_conflict(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async { Finding::Conflict })
}

static CHANGING_FINISH_STARTED: tokio::sync::Notify = tokio::sync::Notify::const_new();
static CHANGING_FINISH_RELEASE: tokio::sync::Notify = tokio::sync::Notify::const_new();
static SLOW_PROBE_STARTED: tokio::sync::Notify = tokio::sync::Notify::const_new();
static CHANGING_PROBE_STARTED: tokio::sync::Notify = tokio::sync::Notify::const_new();
static CHANGING_PROBE_RELEASE: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn slow_published(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async {
        SLOW_PROBE_STARTED.notify_one();
        tokio::time::sleep(Duration::from_secs(6)).await;
        Finding::Published
    })
}

fn changing_published(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async {
        CHANGING_PROBE_STARTED.notify_one();
        CHANGING_PROBE_RELEASE.notified().await;
        Finding::Published
    })
}

fn changing_finished(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async {
        CHANGING_FINISH_STARTED.notify_one();
        CHANGING_FINISH_RELEASE.notified().await;
        Finding::Published
    })
}

static MOVING_FINISH_STARTED: tokio::sync::Notify = tokio::sync::Notify::const_new();
static MOVING_FINISH_RELEASE: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn moving_finished(_: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(async {
        MOVING_FINISH_STARTED.notify_one();
        MOVING_FINISH_RELEASE.notified().await;
        Finding::Published
    })
}

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

struct Fixture {
    pool: PgPool,
    record: PendingStart,
    claim_generation: i64,
    _database: Option<replay_db_rs::ReplayDb>,
}

impl Fixture {
    async fn start() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&database.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        Self::seed(pool, Some(database), "p1").await
    }

    async fn seed(
        pool: PgPool,
        database: Option<replay_db_rs::ReplayDb>,
        project: &str,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let fixture = Self::reserved(pool, database, project).await?;
        fixture
            .attempt(OWNER)
            .open(&fixture.pool, &fixture.run(), STARTED, None)
            .await?;
        Ok(fixture)
    }

    async fn reserved(
        pool: PgPool,
        database: Option<replay_db_rs::ReplayDb>,
        project: &str,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        scarlett_runtime::events::ensure_schema(&pool).await?;
        sqlx::query(
            "INSERT INTO public.scarlett_worker_identities
             (project_id,worker_id,public_key,registered_at_ms,enrollment_id)
             VALUES ($4,$1,$2,1,$3)",
        )
        .bind(VERIFIER)
        .bind(&[9u8; 32][..])
        .bind(ENROLLMENT)
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id,
                 role, thread_id, resource_id, session_id, branch, status, created_at)
             VALUES ($1::uuid, 'local', $2, 'work1', 'build', 'thread1', $2,
                     'session1', 'main', 'active', now())",
        )
        .bind(BINDING)
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_pending_starts
             (id, org_id, factory_project_id, binding_id, kickoff_key, message, status,
              attempts, claim_generation, available_at, lease_owner, lease_expires_at, created_at, updated_at)
             VALUES ($1::uuid, 'local', $4, $3, 'decision-kickoff', 'execute', 'leased',
                     1, 1, now(), $2, now() + interval '1 minute', now(), now())",
        )
        .bind(ID)
        .bind(OWNER)
        .bind(BINDING)
        .bind(project)
        .execute(&pool)
        .await?;
        let record = PendingStart {
            id: ID.into(),
            org_id: "local".into(),
            factory_project_id: project.into(),
            binding_id: BINDING.into(),
            message: Some("execute".into()),
            kickoff_key: "decision-kickoff".into(),
            attempts: 1,
        };
        let fixture = Self {
            _database: database,
            pool,
            record,
            claim_generation: 1,
        };
        Ok(fixture)
    }

    fn attempt<'a>(&'a self, owner: &'a str) -> Attempt<'a> {
        Attempt {
            record: &self.record,
            owner,
        }
    }

    fn run(&self) -> FactoryOpenRun {
        FactoryOpenRun {
            kickoff_id: kickoff_run_id(ID, self.record.attempts),
            binding_id: BINDING.into(),
            role: "build".into(),
            started_by: "local".into(),
            org_id: "local".into(),
            factory_project_id: self.record.factory_project_id.clone(),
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

    async fn claim(
        &mut self,
        attempt: i32,
    ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        self.claim_generation += 1;
        let owner = owner_token(attempt, self.claim_generation);
        sqlx::query("UPDATE factory_pending_starts SET lease_owner=$1, attempts=$2, claim_generation=$3,
                     status='leased', lease_expires_at=clock_timestamp() + interval '1 minute' WHERE id=$4::uuid")
            .bind(&owner)
            .bind(attempt)
            .bind(self.claim_generation)
            .bind(ID)
            .execute(&self.pool)
            .await?;
        self.record.attempts = i64::from(attempt);
        Ok(owner)
    }

    async fn recover(&self, owner: &str) -> Result<Recovery, Error> {
        let (tx, result) = self.attempt(owner).resume(&self.pool, RESUMED, false).await?;
        tx.commit().await?;
        Ok(result)
    }

    async fn recover_with(&self, owner: &str, probe: Probe) -> Result<Recovery, Error> {
        self.recover_finishing(owner, probe, published).await
    }

    async fn recover_finishing(
        &self,
        owner: &str,
        probe: Probe,
        finish: Finish,
    ) -> Result<Recovery, Error> {
        let (tx, result) = self
            .attempt(owner)
            .resume_with(&self.pool, RESUMED, false, probe, finish)
            .await?;
        tx.commit().await?;
        Ok(result)
    }

    async fn seal(&self) -> TestResult {
        self.seal_protected(None).await
    }

    async fn seal_protected(&self, protected_effect_id: Option<&str>) -> TestResult {
        assert!(self.try_seal(protected_effect_id).await?);
        Ok(())
    }

    async fn try_seal(&self, protected_effect_id: Option<&str>) -> Result<bool, super::super::super::publication_receipt::Error> {
        let identity = super::super::super::run_outcome::AttemptIdentity {
            pending_start_id: ID.into(),
            run_id: FIRST.into(),
            org_id: "local".into(),
            factory_project_id: "p1".into(),
            binding_id: BINDING.into(),
            work_item_id: "work1".into(),
            role: "build".into(),
            session_id: "session1".into(),
            thread_id: "thread1".into(),
            resource_id: "p1".into(),
            logical_turn_id: "turn1".into(),
            lease_owner: OWNER.into(),
            attempt_ordinal: 1,
            claim_generation: self.claim_generation,
        };
        super::super::super::publication_receipt::seal(
            &self.pool, &identity, &sealed(publication_effect(), protected_effect_id),
        ).await
    }

    async fn pending(&self) -> Result<(String, i32, Option<String>), sqlx::Error> {
        sqlx::query_as(
            "SELECT status, attempts, lease_owner FROM factory_pending_starts WHERE id=$1::uuid",
        )
        .bind(ID)
        .fetch_one(&self.pool)
        .await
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

async fn seed_consumed_manual_consent(fixture: &Fixture) -> TestResult {
    let decision = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde79";
    sqlx::query(
        "INSERT INTO factory_deferred_decisions \
         (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, \
          causal_chain, decision, status, attempts, available_at, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'p1', 'consumed-consent-eval', 'work1', \
                 'consumed-consent-key', '[]'::jsonb, '{\"type\":\"sendMessage\"}'::jsonb, \
                 'pending', 0, now(), now(), now())",
    )
    .bind(decision)
    .execute(&fixture.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_manual_run_consents \
         (org_id, factory_project_id, decision_id, delivery_generation, authorized_revision, \
          actor_id, consumed_at, consumed_pending_start_id) \
         VALUES ('local', 'p1', $1::uuid, 0, 1, 'local', now(), $2::uuid)",
    )
    .bind(decision)
    .bind(ID)
    .execute(&fixture.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_rolls_back_audit_failure_and_retries_original_completion() -> TestResult
{
    let mut fixture = Fixture::start().await?;
    fixture
        .stage(RunEnd {
            model: Some("fixture-model"),
            usage: Some(Usage {
                tokens: Some(37),
                cost_usd: Some(0.125),
            }),
            ..bare_end(RunOutcome::Complete)
        })
        .await?;
    sqlx::query(
        "ALTER TABLE scarlett.event ADD CONSTRAINT reject_run_end CHECK(kind <> 'run_end')",
    )
    .execute(&fixture.pool)
    .await?;
    let owner = OWNER;
    let err = fixture.recover(owner).await.unwrap_err();
    assert!(
        matches!(&err, Error::Audit(EventError::Store(sqlx::Error::Database(db))) if db.constraint() == Some("reject_run_end"))
    );
    assert_eq!(
        fixture.stored().await?,
        (json!([OWNER, null, null, null]), vec![], true)
    );

    sqlx::query("ALTER TABLE scarlett.event DROP CONSTRAINT reject_run_end")
        .execute(&fixture.pool)
        .await?;
    let first_owner = fixture.claim(1).await?;
    let source = Recovery::Complete(FIRST.into());
    assert_eq!(fixture.recover(&first_owner).await?, source);
    let latest_owner = fixture.claim(99).await?;
    assert_eq!(fixture.recover(&latest_owner).await?, source);
    assert_eq!(
        fixture.stored().await?,
        (
            json!([OWNER, "complete", ENDED, ENDED]),
            vec![json!([
                "run:factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1:end",
                1,
                "local",
                "p1",
                "work1",
                "build",
                ENDED,
                "complete",
                "fixture-model",
                37,
                0.125,
                null
            ])],
            false,
        )
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM factory_open_runs")
            .fetch_one(&fixture.pool)
            .await?,
        1
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn admitted_kickoff_cannot_open_after_its_binding_is_revoked()
-> Result<(), Box<dyn std::error::Error>> {
    let lab = crate::fresh_schema::tests::Lab::open("admitted_kickoff")
        .await?
        .ok_or("requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes")?;
    let mut fixture = Fixture::seed(lab.pool.clone(), None, "p1")
        .await
        .map_err(|error| error.to_string())?;
    let owner = fixture.claim(2).await.map_err(|error| error.to_string())?;
    let active: bool = sqlx::query_scalar(
        "SELECT status = 'active' AND stop_requested_at IS NULL
         FROM factory_run_bindings WHERE id = $1::uuid",
    )
    .bind(BINDING)
    .fetch_one(&fixture.pool)
    .await?;
    assert!(active);
    sqlx::query("UPDATE factory_run_bindings SET status = 'revoked', revoked_at = now() WHERE id = $1::uuid")
        .bind(BINDING)
        .execute(&fixture.pool)
        .await?;

    let mut run = fixture.run();
    run.owner_id = Some(owner.clone());
    let result = fixture
        .attempt(&owner)
        .open(&fixture.pool, &run, STARTED, None)
        .await;
    let opened: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_open_runs WHERE kickoff_id = $1)")
            .bind(&run.kickoff_id)
            .fetch_one(&fixture.pool)
            .await?;
    drop(fixture);
    lab.finish().await?;
    assert!(!opened, "revoked binding allowed kickoff to open");
    assert!(matches!(result, Err(Error::OwnershipLost)), "{result:?}");
    Ok(())
}

#[tokio::test]
async fn kickoff_history_has_one_start_and_end_after_replay() -> TestResult {
    for (outcome, reason) in [
        (RunOutcome::Complete, "completed"),
        (RunOutcome::Error, "error"),
        (RunOutcome::Interrupted, "aborted"),
    ] {
        let mut fixture = Fixture::start().await?;
        fixture.stage(bare_end(outcome)).await?;
        sqlx::query("ALTER TABLE audit_events ADD CONSTRAINT reject_history CHECK(action <> 'factory.run.ended')")
            .execute(&fixture.pool)
            .await?;
        assert!(matches!(
            fixture.recover(OWNER).await,
            Err(Error::Audit(EventError::Store(sqlx::Error::Database(db))))
                if db.constraint() == Some("reject_history")
        ));
        assert_eq!(
            fixture.stored().await?,
            (json!([OWNER, null, null, null]), vec![], true)
        );
        sqlx::query("ALTER TABLE audit_events DROP CONSTRAINT reject_history")
            .execute(&fixture.pool)
            .await?;
        fixture.recover(OWNER).await?;
        if outcome == RunOutcome::Complete {
            fixture.recover(OWNER).await?;
        }
        let events: Vec<(String, String, String, Value, Value)> = sqlx::query_as(
            "SELECT action, actor_type, actor_id, targets, metadata FROM audit_events
             WHERE org_id='local' AND factory_project_id='p1' ORDER BY occurred_at",
        )
        .fetch_all(&fixture.pool)
        .await?;
        let targets = json!([{"type": "work_item", "id": "work1"}]);
        let meta = json!({
            "bindingId":BINDING, "role":"build", "startedBy":"local", "sessionId":"session1",
            "threadId":"thread1", "branch":"main", "kickoffId":FIRST,
        });
        let mut ending = meta.clone();
        ending["reason"] = json!(reason);
        ending["startedAt"] = json!(STARTED);
        ending["usage"] = json!({"status":"unreported"});
        assert_eq!(
            events,
            vec![
                (
                    "factory.run.started".into(),
                    "user".into(),
                    "local".into(),
                    targets.clone(),
                    meta
                ),
                (
                    "factory.run.ended".into(),
                    "agent".into(),
                    "agent:thread1".into(),
                    targets,
                    ending
                ),
            ]
        );
    }
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_releases_its_claim_lock_if_the_audit_table_is_blocked() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.stage(bare_end(RunOutcome::Complete)).await?;
    let owner = OWNER;
    let mut blocker = fixture.pool.begin().await?;
    sqlx::query("LOCK TABLE scarlett.event IN SHARE MODE")
        .execute(&mut *blocker)
        .await?;
    let result =
        tokio::time::timeout(std::time::Duration::from_secs(4), fixture.recover(owner)).await?;
    assert!(
        matches!(result, Err(Error::Audit(EventError::Store(sqlx::Error::Database(db))))
        if db.code().as_deref() == Some("55P03"))
    );
    let store = scarlett_runtime::dispatcher::pending_store::PgPendingStartStore {
        pool: fixture.pool.clone(),
        owner_id: owner.into(),
    };
    let now = chrono::Utc::now().timestamp_millis();
    assert!(store.renew(&fixture.record, now + 30_000).await?);
    assert_eq!(
        fixture.stored().await?,
        (json!([OWNER, null, null, null]), vec![], true)
    );
    blocker.rollback().await?;
    assert_eq!(
        fixture.recover(owner).await?,
        Recovery::Complete(FIRST.into())
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_rejects_stale_pending_lease_and_changed_run_owner() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let end = bare_end(RunOutcome::Complete);
    fixture.stage(end).await?;
    fixture.stage(end).await?;
    let stale_owner = fixture.claim(1).await?;
    let current_owner = fixture.claim(1).await?;
    let mut stale_record = fixture.record.clone();
    stale_record.attempts = 1;
    let stale = Attempt {
        record: &stale_record,
        owner: &stale_owner,
    };
    assert!(matches!(
        stale.resume(&fixture.pool, RESUMED, false).await,
        Err(Error::OwnershipLost)
    ));
    assert!(matches!(
        stale
            .stage_completion(&fixture.pool, FIRST, ENDED, &end)
            .await,
        Err(Error::OwnershipLost)
    ));
    assert_eq!(
        fixture.stored().await?,
        (json!([OWNER, null, null, null]), vec![], true)
    );
    sqlx::query("UPDATE factory_open_runs SET owner_id='replaced' WHERE kickoff_id=$1")
        .bind(FIRST)
        .execute(&fixture.pool)
        .await?;
    assert!(matches!(
        fixture.recover(&current_owner).await,
        Err(Error::OwnershipLost)
    ));
    assert_eq!(
        fixture.stored().await?,
        (json!(["replaced", null, null, null]), vec![], true)
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_preserves_older_rows_and_preserves_existing_audit() -> TestResult {
    let mut fixture = Fixture::start().await?;
    sqlx::query(
        "UPDATE factory_open_runs SET end_reason='complete', ended_at=$2 WHERE kickoff_id=$1",
    )
    .bind(FIRST)
    .bind(ENDED)
    .execute(&fixture.pool)
    .await?;
    let mut historical = fixture.run();
    historical.kickoff_id = "different-kickoff".into();
    historical.owner_id = None;
    assert!(runs::open(&fixture.pool, &historical, 1).await?);
    sqlx::query("UPDATE factory_open_runs SET end_reason='aborted', ended_at=2, closed_at=3 WHERE kickoff_id='different-kickoff'")
        .execute(&fixture.pool).await?;
    let current_owner = fixture.claim(2).await?;
    assert_eq!(
        fixture.recover(&current_owner).await?,
        Recovery::Complete(FIRST.into())
    );
    assert_eq!(
        fixture.stored().await?,
        (
            json!([OWNER, "complete", ENDED, RESUMED]),
            vec![json!([
                "run:factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1:end",
                1,
                "local",
                "p1",
                "work1",
                "build",
                ENDED,
                "complete",
                null,
                null,
                null,
                null
            ])],
            false,
        )
    );
    let snapshot = fixture.stored().await?;
    sqlx::query("ALTER TABLE scarlett.event ADD CONSTRAINT reject_inserted_model CHECK (model IS NOT NULL) NOT VALID")
        .execute(&fixture.pool).await?;
    assert_eq!(
        fixture.recover(&current_owner).await?,
        Recovery::Complete(FIRST.into())
    );
    assert_eq!(fixture.stored().await?, snapshot);
    assert_eq!(
        sqlx::query_scalar::<_, Value>(
            "SELECT jsonb_build_array(owner_id, end_reason, ended_at, closed_at)
         FROM factory_open_runs WHERE kickoff_id='different-kickoff'",
        )
        .fetch_one(&fixture.pool)
        .await?,
        json!([null, "aborted", 2, 3])
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_leaves_unknown_older_end_untouched() -> TestResult {
    let mut fixture = Fixture::start().await?;
    sqlx::query(
        "UPDATE factory_open_runs SET end_reason='aborted', ended_at=$2 WHERE kickoff_id=$1",
    )
    .bind(FIRST)
    .bind(ENDED)
    .execute(&fixture.pool)
    .await?;
    let current_owner = fixture.claim(2).await?;
    assert_eq!(fixture.recover(&current_owner).await?, Recovery::Settled);
    assert_eq!(fixture.pending().await?, ("failed".into(), 1, None));
    assert_eq!(
        fixture.stored().await?,
        (json!([OWNER, "aborted", ENDED, null]), vec![], false)
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_does_not_relaunch_an_open_attempt_with_unknown_outcome() -> TestResult {
    let mut fixture = Fixture::start().await?;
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
    assert_eq!(row.attempts, 2);
    assert_eq!(row.claim_generation, 2);
    let store = scarlett_runtime::dispatcher::pending_store::PgPendingStartStore {
        pool: fixture.pool.clone(),
        owner_id: OWNER.into(),
    };
    assert!(!store.renew(&fixture.record, now + 30_000).await?);
    assert!(!store.complete_claim(&fixture.record).await?);
    assert!(!store.defer(&fixture.record, now).await?);
    assert!(
        !store
            .settle_failure(
                &fixture.record,
                &scarlett_runtime::run_start::StartError::unknown("stale"),
                now,
            )
            .await
            .map_err(|error| format!("{error:?}"))?
    );
    let (_stop, shutdown) = tokio::sync::watch::channel(false);
    let effects = Effects {
        runtime: Runtime::new(fixture.pool.clone(), shutdown),
        storage: crate::units::agent_controller::test_support::storage_at(
            &fixture
                ._database
                .as_ref()
                .ok_or("missing replay database")?
                .url(),
        ),
        feed: Default::default(),
        owner: claim.owner_id.to_owned(),
    };
    let mut reclaimed_record = fixture.record.clone();
    reclaimed_record.attempts = i64::from(row.attempts);
    let result = effects
        .run(reclaimed_record, owner)
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(result, PendingStartDisposition::Settled);
    assert_eq!(fixture.pending().await?, ("failed".into(), 1, None));
    let (run, ends, has_receipt) = fixture.stored().await?;
    assert_eq!(run[0], OWNER);
    assert!(run[1].is_null() && run[2].is_null());
    assert!(run[3].as_i64().is_some());
    let [end] = ends.as_slice() else {
        return Err(format!("expected one run end, found {ends:?}").into());
    };
    assert_eq!(end[1], 1);
    assert_eq!(end[6], run[3]);
    assert_eq!(end[7], "unknown");
    assert!(end[8].is_null() && end[9].is_null() && end[10].is_null() && end[11].is_null());
    assert!(!has_receipt);
    assert!(
        claim_pending_starts_for_org(&fixture.pool, claim, "local")
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_releases_timed_out_move_without_another_move() -> TestResult {
    stopped_move_releases_card(false).await
}

#[tokio::test]
async fn kickoff_settlement_releases_abandoned_stopped_run_on_restart() -> TestResult {
    stopped_move_releases_card(true).await
}

const PROJECT: &str = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde80";
const CARD: &str = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde81";

async fn card_in_work()
-> Result<(replay_db_rs::ReplayDb, ProjectReads), Box<dyn std::error::Error + Send + Sync>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage =
        crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = &storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    scarlett_runtime::events::ensure_schema(pool).await?;
    let (project, card) = (PROJECT, CARD);
    let work = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde82";
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
                 VALUES ($1::uuid, 'local', 'local', 'Stopped moves', now(), now())",
    )
    .bind(project)
    .execute(pool)
    .await?;
    crate::units::intake_registry::seed_new_project(pool, "local", project).await?;
    sqlx::query(
        "WITH item AS (
             INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
             VALUES ($3::uuid,'local',$1,'Stopped move',now(),now())
         )
         INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
             stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
         VALUES ($2::uuid,'local',$1,$3,'work','[\"execute\"]',
             '[{\"stage\":\"execute\",\"enteredAt\":\"2000-01-01T00:00:00Z\",\"by\":\"local\"}]',
             '{}','{\"estimatedModules\":1}',1,'local',now(),now(),now())",
    ).bind(project).bind(card).bind(work).execute(pool).await?;

    Ok((db, storage))
}

async fn start_work(
    pool: &PgPool,
    session: &str,
) -> Result<(PendingStart, RunBinding, String), Box<dyn std::error::Error + Send + Sync>> {
    let (project, card) = (PROJECT, CARD);
    let id = uuid::Uuid::new_v4().to_string();
    let pending = uuid::Uuid::new_v4().to_string();
    let bound = sqlx::query_scalar::<_, String>(
        "INSERT INTO factory_run_bindings (id,org_id,factory_project_id,work_item_id,role,
                thread_id,resource_id,session_id,branch,status,created_at)
             SELECT $1::uuid,'local',$2,$3,'work',$4,$2,$4,'main','active',now()
             WHERE NOT EXISTS (SELECT 1 FROM factory_run_bindings
                 WHERE org_id='local' AND factory_project_id=$2 AND work_item_id=$3
                   AND role='work' AND status='active')
             RETURNING id::text",
    )
    .bind(&id)
    .bind(project)
    .bind(card)
    .bind(session)
    .fetch_one(pool)
    .await?;
    sqlx::query("UPDATE factory_board_items SET sessions=jsonb_build_object('work',jsonb_build_object('sessionId',$2::text))
                     WHERE id=$1::uuid")
            .bind(card).bind(session).execute(pool).await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts
                (id,org_id,factory_project_id,binding_id,kickoff_key,message,status,attempts,
                 claim_generation,available_at,lease_owner,lease_expires_at,created_at,updated_at)
             VALUES ($1::uuid,'local',$2,$3,$1::text,'execute','leased',1,1,now(),$4,
                     now()+interval '1 minute',now(),now())",
    )
    .bind(&pending)
    .bind(project)
    .bind(&bound)
    .bind(OWNER)
    .execute(pool)
    .await?;
    let record = PendingStart {
        id: pending.clone(),
        org_id: "local".into(),
        factory_project_id: project.into(),
        binding_id: bound.clone(),
        message: Some("execute".into()),
        kickoff_key: pending,
        attempts: 1,
    };
    let binding = RunBinding {
        id: bound.clone(),
        session_id: session.into(),
        thread_id: session.into(),
        resource_id: project.into(),
    };
    let attempt = Attempt {
        record: &record,
        owner: OWNER,
    };
    let run_id = attempt.run_id();
    attempt
        .open(
            pool,
            &FactoryOpenRun {
                kickoff_id: run_id.clone(),
                binding_id: bound,
                role: "work".into(),
                started_by: "local".into(),
                org_id: "local".into(),
                factory_project_id: project.into(),
                work_item_id: card.into(),
                work_item_name: None,
                session_id: session.into(),
                thread_id: session.into(),
                branch: "main".into(),
                owner_id: Some(OWNER.into()),
                heartbeat_at: Some(STARTED),
                started_at: Some(STARTED),
            },
            STARTED,
            None,
        )
        .await?;
    Ok((record, binding, run_id))
}

async fn card_stage(pool: &PgPool) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar("SELECT stages->0 FROM factory_board_items WHERE id=$1::uuid")
        .bind(CARD)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn closed_run_needs_a_committed_phase_move_to_replay_after_revocation() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.stage(bare_end(RunOutcome::Complete)).await?;
    assert_eq!(
        fixture.recover(OWNER).await?,
        Recovery::Complete(FIRST.into())
    );
    sqlx::query(
        "UPDATE factory_run_bindings SET status='revoked', revoked_at=now() WHERE id=$1::uuid",
    )
    .bind(BINDING)
    .execute(&fixture.pool)
    .await?;
    assert!(matches!(
        fixture.recover(OWNER).await,
        Err(Error::OwnershipLost)
    ));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_moves_a_published_card_on_when_its_run_fails() -> TestResult {
    use crate::units::run_outcome::{self as outcome, Finished, OutcomeClaim};

    for (end, publishes, report, stage) in [
        ("completed", true, None, "pr-review"),
        ("failed", true, None, "pr-review"),
        ("unknown", true, None, "pr-review"),
        ("crashed", true, None, "pr-review"),
        ("failed", true, Some("done"), "done"),
        ("stopped", true, None, "execute"),
        ("unknown and stopped", true, None, "execute"),
        ("unknown and stopped", false, None, "execute"),
        ("failed", false, None, "execute"),
        ("unknown", false, None, "execute"),
        ("crashed", false, None, "execute"),
    ] {
        let case = format!("{end}, publishes: {publishes}, report: {report:?}");
        let (_db, storage) = card_in_work().await?;
        let pool = &storage.pool;
        let (record, binding, run) = start_work(pool, "seat").await?;
        let attempt = Attempt {
            record: &record,
            owner: OWNER,
        };
        let feed = Default::default();
        let claim = OutcomeClaim::new(&record, OWNER);
        let mut tool = outcome::prepare(&storage, &binding, &run)
            .await?
            .ok_or("run cannot report outcomes")?;
        if let Some(report) = report {
            let args = json!({"outcome":report,"reason":"Nothing to review"});
            tool.execute(&storage, &feed, &claim, &args).await?;
        }
        if publishes {
            let pull = crate::units::github_collaborator::PullRequest {
                url: "https://github.com/owner/repo/pull/7".into(),
                number: 7,
                repository_id: Some(1),
            };
            tool.attach_pull_request(&storage, &feed, &claim, &pull, "main", &"a".repeat(40))
                .await?;
        }
        let receipt = match end {
            "completed" => Some(RunOutcome::Complete),
            "failed" => Some(RunOutcome::Error),
            "stopped" => Some(RunOutcome::Interrupted),
            _ => None,
        };
        if let Some(receipt) = receipt {
            attempt
                .stage_completion(pool, &run, ENDED, &bare_end(receipt))
                .await?
                .commit()
                .await?;
        }
        let recovery = if end.starts_with("unknown") {
            attempt
                .settle_unconfirmed_provider(pool, ENDED, end != "unknown", None)
                .await?
        } else {
            let (tx, recovery) = attempt.resume(pool, RESUMED, false).await?;
            tx.commit().await?;
            recovery
        };
        if stage == "execute" {
            assert_eq!(recovery, Recovery::Settled, "{case}");
        } else {
            assert_eq!(recovery, Recovery::Complete(run.clone()), "{case}");
            let (tx, again) = attempt.resume(pool, RESUMED, false).await?;
            tx.commit().await?;
            assert_eq!(again, recovery, "{case}");
            assert!(
                matches!(
                    outcome::finish(&storage, &feed, &binding, &run).await,
                    Ok(Finished::Accepted)
                ),
                "{case}"
            );
            let (tx, again) = attempt.resume(pool, RESUMED, false).await?;
            tx.commit().await?;
            assert_eq!(again, recovery, "{case}");
        }
        assert_eq!(card_stage(pool).await?, stage, "{case}");
        if end.ends_with("stopped") {
            let saved: (String, String, String) = sqlx::query_as(
                "SELECT e.outcome, s.status, s.last_error FROM scarlett.event e
                 JOIN factory_pending_starts s ON s.id=$2::uuid
                 WHERE e.run_id=$1 AND e.kind='run_end'",
            )
            .bind(&run)
            .bind(&record.id)
            .fetch_one(pool)
            .await?;
            assert_eq!(
                saved,
                (
                    "interrupted".into(),
                    "failed".into(),
                    "The run was stopped.".into()
                ),
                "{case}"
            );
        }
        if end == "failed" {
            let recorded: String = sqlx::query_scalar(
                "SELECT outcome FROM scarlett.event WHERE run_id=$1 AND kind='run_end'",
            )
            .bind(&run)
            .fetch_one(pool)
            .await?;
            assert_eq!(recorded, "error", "{case}");
        }
    }
    Ok(())
}

async fn stopped_move_releases_card(abandoned: bool) -> TestResult {
    use crate::units::run_outcome::{self as outcome, Finished, OutcomeClaim};
    use crate::units::work_item_transition_store::{
        Allowance, ManualMove, Move, Outcome, interruptible_manual,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let (_db, storage) = card_in_work().await?;
    let pool = &storage.pool;
    let (project, card) = (PROJECT, CARD);
    let (mut old, old_binding, old_run) = start_work(pool, "stopped-seat").await?;
    sqlx::query("UPDATE factory_board_items SET metadata = metadata - 'estimatedModules' WHERE id=$1::uuid")
        .bind(card).execute(pool).await?;
    let old_attempt = Attempt {
        record: &old,
        owner: OWNER,
    };
    let (_, shutdown) = tokio::sync::watch::channel(false);
    let runtime = Runtime::new(pool.clone(), shutdown);
    if abandoned {
        sqlx::query("UPDATE factory_run_bindings SET stop_requested_at=now() WHERE id=$1::uuid")
            .bind(&old_binding.id)
            .execute(pool)
            .await?;
        sqlx::query("UPDATE factory_pending_starts SET lease_expires_at=now()-interval '1 second' WHERE id=$1::uuid")
            .bind(&old.id).execute(pool).await?;
        let now = chrono::Utc::now().timestamp_millis();
        let owner = format!("factory:{WORKER}");
        let recovered = claim_pending_starts_for_org(
            pool,
            LeaseClaim {
                owner_id: &owner,
                now_ms: now,
                lease_expires_at_ms: now + 30_000,
                limit: 1,
            },
            "local",
        )
        .await?;
        let recovered = recovered.first().ok_or("abandoned stop not recovered")?;
        old.attempts = i64::from(recovered.attempts);
        let effects = Effects {
            runtime,
            storage: storage.clone(),
            feed: Default::default(),
            owner,
        };
        assert_eq!(
            effects
                .run(
                    old.clone(),
                    recovered
                        .lease_owner
                        .as_deref()
                        .ok_or("missing new owner")?
                )
                .await
                .map_err(|e| format!("{e:?}"))?,
            PendingStartDisposition::Settled
        );
    } else {
        let (board, board_revision): (String, i32) = sqlx::query_as(
            "SELECT id::text, revision FROM factory_boards WHERE factory_project_id=$1 AND board_key='work'",
        ).bind(project).fetch_one(pool).await?;
        let cancel = Arc::new(AtomicBool::new(false));
        let registration = runtime.turns.register_cancellation(
            old_binding.session_id.clone(),
            cancel.clone(),
            Arc::default(),
            old_binding.thread_id.clone(),
            old_run.clone(),
        );
        let request = Move {
            org: "local",
            project,
            actor: "local",
            card,
            board: "work",
            board_id: &board,
            board_revision,
            stage: "planning",
            expected: 1,
            ingress: "human:stop-timeout",
            cause: "board_drag",
            reenter: false,
            runner: None,
            headers: None,
        };
        let transition = interruptible_manual(
            pool,
            &request,
            ManualMove::Working,
            &runtime.turns,
            Duration::ZERO,
            |_| Some(Allowance::Allowed),
        )
        .await?;
        let Outcome::Evaluated {
            result,
            changed: false,
            ..
        } = transition
        else {
            return Err("expected timed-out move without moving".into());
        };
        assert_eq!(result["code"], "card_busy");
        assert!(cancel.load(Ordering::Relaxed));
        drop(registration);
        old_attempt
            .stage_completion(pool, &old_run, ENDED, &bare_end(RunOutcome::Interrupted))
            .await?
            .commit()
            .await?;
        let (tx, result) = old_attempt.resume(pool, RESUMED, false).await?;
        assert_eq!(result, Recovery::Settled);
        tx.commit().await?;
    }

    let retired: (String, Value, Value, String) = sqlx::query_as(
        "SELECT r.status, b.stages, b.sessions, p.status FROM factory_run_bindings r
         JOIN factory_board_items b ON b.id::text=r.work_item_id
         JOIN factory_pending_starts p ON p.binding_id=r.id::text WHERE r.id=$1::uuid",
    )
    .bind(&old_binding.id)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        retired,
        (
            "revoked".into(),
            json!(["execute"]),
            json!({}),
            "failed".into()
        )
    );

    sqlx::query("UPDATE factory_board_items SET metadata = metadata || '{\"estimatedModules\":1}'::jsonb WHERE id=$1::uuid")
        .bind(card).execute(pool).await?;
    let (new, binding, run) = start_work(pool, "fresh-seat").await?;
    let feed = Default::default();
    let claim = OutcomeClaim::new(&new, OWNER);
    assert_ne!(binding.id, old_binding.id);
    outcome::prepare(&storage, &binding, &run)
        .await?
        .ok_or("fresh run cannot report outcomes")?
        .execute(
            &storage,
            &feed,
            &claim,
            &json!({"outcome":"done","reason":"Replacement completed"}),
        )
        .await?;
    let attempt = Attempt {
        record: &new,
        owner: OWNER,
    };
    attempt
        .stage_completion(pool, &run, ENDED, &bare_end(RunOutcome::Complete))
        .await?
        .commit()
        .await?;
    let (tx, result) = attempt.resume(pool, RESUMED, false).await?;
    assert_eq!(result, Recovery::Complete(run.clone()));
    tx.commit().await?;
    assert!(matches!(
        outcome::finish(&storage, &feed, &binding, &run).await,
        Ok(Finished::Accepted)
    ));
    assert_eq!(card_stage(pool).await?, "done");
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_leaves_matching_ownerless_completion_unchanged() -> TestResult {
    let mut fixture = Fixture::start().await?;
    sqlx::query("UPDATE factory_open_runs SET owner_id=NULL, end_reason='complete', ended_at=$2 WHERE kickoff_id=$1")
        .bind(FIRST).bind(ENDED).execute(&fixture.pool).await?;
    let current_owner = fixture.claim(2).await?;
    assert_eq!(
        fixture.recover(&current_owner).await?,
        Recovery::OlderComplete
    );
    assert_eq!(
        fixture.stored().await?,
        (json!([null, "complete", ENDED, null]), vec![], false)
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_keeps_receipt_if_the_caller_rolls_back_the_transaction() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.stage(bare_end(RunOutcome::Complete)).await?;
    let owner = OWNER;
    let (tx, disposition) = fixture
        .attempt(owner)
        .resume(&fixture.pool, RESUMED, false)
        .await?;
    assert_eq!(disposition, Recovery::Complete(FIRST.to_owned()));
    assert_eq!(
        fixture.stored().await?,
        (json!([OWNER, null, null, null]), vec![], true)
    );
    tx.rollback().await?;
    assert_eq!(
        fixture.stored().await?,
        (json!([OWNER, null, null, null]), vec![], true)
    );
    assert_eq!(
        fixture.recover(owner).await?,
        Recovery::Complete(FIRST.into())
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_publishes_terminal_failure_using_the_recovered_run_attempt()
-> TestResult {
    let mut fixture = Fixture::start().await?;
    let fifth = kickoff_run_id(ID, 5);
    let fifth_owner = fixture.claim(5).await?;
    let mut run = fixture.run();
    run.owner_id = Some(fifth_owner.clone());
    fixture
        .attempt(&fifth_owner)
        .open(
            &fixture.pool,
            &run,
            STARTED,
            Some(mid_audit()),
        )
        .await?;
    let tier: Option<String> = sqlx::query_scalar(
        "SELECT detail->>'tier' FROM scarlett.event WHERE kind = 'run_start' AND run_id = $1",
    )
    .bind(&fifth)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(tier.as_deref(), Some("escalated"));
    let reason: (String, String, String) = sqlx::query_as("SELECT model,detail->>'reason',detail->>'failedTries' FROM scarlett.event WHERE kind='run_start' AND run_id=$1")
        .bind(&run.kickoff_id).fetch_one(&fixture.pool).await?;
    assert_eq!(reason, ("gpt-5.6-luna".into(), "Cheap attempt limit reached".into(), "3".into()));
    let actual: String = sqlx::query_scalar("SELECT detail->>'routeTier' FROM scarlett.event WHERE kind='run_start' AND run_id=$1")
        .bind(&fifth).fetch_one(&fixture.pool).await?;
    assert_eq!(actual, "mid");
    fixture
        .attempt(&fifth_owner)
        .stage_completion(&fixture.pool, &fifth, ENDED, &bare_end(RunOutcome::Error))
        .await?
        .commit()
        .await?;
    let sixth_owner = fixture.claim(6).await?;
    let (tx, state) = fixture
        .attempt(&sixth_owner)
        .resume(&fixture.pool, RESUMED, false)
        .await?;
    assert_eq!(state, Recovery::Settled);
    assert_eq!(
        fixture.pending().await?,
        ("leased".into(), 6, Some(sixth_owner.clone()))
    );
    tx.rollback().await?;
    assert_eq!(
        fixture.pending().await?,
        ("leased".into(), 6, Some(sixth_owner.clone()))
    );
    assert_eq!(fixture.recover(&sixth_owner).await?, Recovery::Settled);
    assert_eq!(fixture.pending().await?, ("failed".into(), 5, None));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_terminalizes_consumed_manual_consent_with_receipt() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    seed_consumed_manual_consent(&fixture).await?;

    assert_eq!(fixture.recover(OWNER).await?, Recovery::Settled);
    assert_eq!(fixture.pending().await?, ("failed".into(), 1, None));
    assert_eq!(
        fixture.stored().await?,
        (
            json!([OWNER, "error", ENDED, ENDED]),
            vec![json!([
                "run:factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1:end",
                1,
                "local",
                "p1",
                "work1",
                "build",
                ENDED,
                "error",
                null,
                null,
                null,
                null
            ])],
            false
        )
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_terminalizes_consumed_manual_consent_without_receipt() -> TestResult {
    let mut fixture = Fixture::start().await?;
    sqlx::query("UPDATE factory_open_runs SET end_reason='error', ended_at=$2 WHERE kickoff_id=$1")
        .bind(FIRST)
        .bind(ENDED)
        .execute(&fixture.pool)
        .await?;
    seed_consumed_manual_consent(&fixture).await?;

    assert_eq!(fixture.recover(OWNER).await?, Recovery::Settled);
    assert_eq!(fixture.pending().await?, ("failed".into(), 1, None));
    let (run, audits, receipt) = fixture.stored().await?;
    assert_eq!(run, json!([OWNER, "error", ENDED, RESUMED]));
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0][7], "error");
    assert!(!receipt);
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_retries_statement_timeout_inside_the_owned_claim() -> TestResult {
    let mut fixture = Fixture::start().await?;
    sqlx::raw_sql(
        "CREATE SEQUENCE scarlett.receipt_write_attempt;
         CREATE FUNCTION scarlett.slow_once() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF nextval('scarlett.receipt_write_attempt') = 1 THEN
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
    let end = super::super::metered_end(&meter, RunOutcome::Complete);
    persist_kickoff_completion(
        &fixture.attempt(OWNER),
        &fixture.pool,
        &fixture.run(),
        ENDED,
        &end,
        &meter,
    )
    .await?;
    let writes: i64 = sqlx::query_scalar("SELECT last_value FROM scarlett.receipt_write_attempt")
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(writes, 2);
    assert_eq!(
        fixture.recover(OWNER).await?,
        Recovery::Complete(FIRST.to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_audits_run_end_for_matching_native_owner_without_receipt() -> TestResult
{
    let mut fixture = Fixture::start().await?;
    sqlx::query(
        "UPDATE factory_open_runs SET end_reason='complete', ended_at=$2 WHERE kickoff_id=$1",
    )
    .bind(FIRST)
    .bind(ENDED)
    .execute(&fixture.pool)
    .await?;

    assert_eq!(
        fixture.recover(OWNER).await?,
        Recovery::Complete(FIRST.to_owned())
    );
    let (stored_run, audits, receipt) = fixture.stored().await?;
    assert_eq!(stored_run, json!([OWNER, "complete", ENDED, RESUMED]));
    assert!(!receipt);
    assert_eq!(
        audits,
        [json!([
            "run:factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1:end",
            1,
            "local",
            "p1",
            "work1",
            "build",
            ENDED,
            "complete",
            null,
            null,
            null,
            null
        ])]
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_rejects_run_end_from_a_different_native_owner_generation() -> TestResult
{
    let mut fixture = Fixture::start().await?;
    let different_generation_owner = owner_token(1, 2);
    sqlx::query(
        "UPDATE factory_open_runs
         SET owner_id=$1, end_reason='complete', ended_at=$2 WHERE kickoff_id=$3",
    )
    .bind(&different_generation_owner)
    .bind(ENDED)
    .bind(FIRST)
    .execute(&fixture.pool)
    .await?;

    assert_eq!(fixture.recover(OWNER).await?, Recovery::OlderComplete);
    assert_eq!(
        fixture.stored().await?,
        (
            json!([different_generation_owner, "complete", ENDED, null]),
            vec![],
            false,
        )
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_retries_lock_timeout_inside_the_owned_claim() -> TestResult {
    let mut fixture = Fixture::start().await?;
    sqlx::raw_sql(
        "CREATE SEQUENCE scarlett.receipt_write_attempt;
         CREATE FUNCTION scarlett.lock_once() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF nextval('scarlett.receipt_write_attempt') = 1 THEN
                 PERFORM pg_advisory_xact_lock(712314);
             END IF;
             RETURN NEW;
         END;
         $$;
         CREATE TRIGGER lock_once BEFORE INSERT ON scarlett.kickoff_completion
         FOR EACH ROW EXECUTE FUNCTION scarlett.lock_once()",
    )
    .execute(&fixture.pool)
    .await?;
    let mut blocker = fixture.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(712314)")
        .execute(&mut *blocker)
        .await?;
    let meter = TurnMeter::default();
    let end = super::super::metered_end(&meter, RunOutcome::Complete);
    persist_kickoff_completion(
        &fixture.attempt(OWNER),
        &fixture.pool,
        &fixture.run(),
        ENDED,
        &end,
        &meter,
    )
    .await?;
    blocker.rollback().await?;
    let writes: i64 = sqlx::query_scalar("SELECT last_value FROM scarlett.receipt_write_attempt")
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(writes, 2);
    assert_eq!(
        fixture.recover(OWNER).await?,
        Recovery::Complete(FIRST.to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_classifies_transient_database_failures_for_retry() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let mut blocker = fixture.pool.acquire().await?;
    sqlx::query("BEGIN").execute(&mut *blocker).await?;
    sqlx::query("LOCK TABLE scarlett.kickoff_completion IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await?;
    let mut locked_conn = fixture.pool.acquire().await?;
    sqlx::query("SET lock_timeout = '500ms'")
        .execute(&mut *locked_conn)
        .await?;
    let locked = sqlx::query(
        "INSERT INTO scarlett.kickoff_completion (run_id, owner_id, at_ms, outcome)
         VALUES ('lock-probe', 'local', 0, 'complete')",
    )
    .execute(&mut *locked_conn)
    .await
    .unwrap_err();
    sqlx::query("COMMIT").execute(&mut *blocker).await?;
    assert!(retryable_receipt_write(&Error::Database(locked)));
    let mut timed_conn = fixture.pool.acquire().await?;
    sqlx::query("SET statement_timeout = '500ms'")
        .execute(&mut *timed_conn)
        .await?;
    let timed_out = sqlx::query("SELECT pg_sleep(3)")
        .execute(&mut *timed_conn)
        .await
        .unwrap_err();
    assert!(retryable_receipt_write(&Error::Database(timed_out)));
    let fatal = sqlx::query("SELECT 1/0")
        .fetch_one(&fixture.pool)
        .await
        .unwrap_err();
    assert!(!retryable_receipt_write(&Error::Database(fatal)));
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_cascades_staged_telemetry_when_receipt_is_deleted() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let meter = super::super::TurnMeter::default();
    let end = super::super::metered_end(&meter, RunOutcome::Complete);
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
async fn flag_off_recovery_parks_original_telemetry_until_enabled_startup() -> TestResult {
    let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&database.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Telemetry recovery',now(),now())")
        .bind(PROJECT).execute(&pool).await?;
    let mut fixture = Fixture::reserved(pool, Some(database), PROJECT).await?;
    let mut run = fixture.run();
    run.started_by = "signed-in-user".into();
    fixture.attempt(OWNER).open(&fixture.pool, &run, STARTED, None).await?;
    fixture.stage(bare_end(RunOutcome::Complete)).await?;
    let evidence = json!({
        "calls": [{
            "started_at_ms": STARTED + 2, "ended_at_ms": ENDED - 1, "provider": "openai", "model": null,
            "input_tokens": 13, "output_tokens": 7, "cache_read_tokens": 5, "reasoning_tokens": 2,
            "price": null,
        }],
        "incomplete": false,
    });
    sqlx::query(
        "INSERT INTO scarlett.kickoff_completion_telemetry
            (run_id, org_id, factory_project_id, attempt, at_ms, evidence)
         VALUES ($1, 'local', $4, 1, $2, $3)",
    )
    .bind(FIRST)
    .bind(ENDED)
    .bind(sqlx::types::Json(&evidence))
    .bind(PROJECT)
    .execute(&fixture.pool)
    .await?;
    let current_owner = fixture.claim(1).await?;
    assert_eq!(
        fixture.recover(&current_owner).await?,
        Recovery::Complete(FIRST.to_owned())
    );
    let (run, audits, has_receipt) = fixture.stored().await?;
    assert_eq!(run, json!([OWNER, "complete", ENDED, ENDED]));
    assert_eq!(audits.len(), 1);
    assert!(!has_receipt);
    let sidecar_left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett.kickoff_completion_telemetry WHERE run_id = $1",
    )
    .bind(FIRST)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(sidecar_left, 0);
    let parked = |pool: PgPool| async move {
        sqlx::query_as::<_, (String, String, String, i64, i64, i64, Value, String)>(
            "SELECT run_id, org_id, factory_project_id, attempt, started_at_ms, at_ms, evidence, outcome
             FROM scarlett.kickoff_telemetry_drain",
        ).fetch_one(&pool).await
    };
    let expected = (
        FIRST.to_owned(),
        "local".to_owned(),
        PROJECT.to_owned(),
        1,
        STARTED,
        ENDED,
        evidence,
        "complete".to_owned(),
    );
    let (stop, stopped) = tokio::sync::watch::channel(false);
    tokio::time::timeout(
        Duration::from_secs(1),
        telemetry_settlement::run_drain(fixture.pool.clone(), stopped, false),
    )
    .await?;
    assert_eq!(parked(fixture.pool.clone()).await?, expected);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('public.scarlett_observability_events') IS NOT NULL"
        )
        .fetch_one(&fixture.pool)
        .await?
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_ai_spans")
            .fetch_one(&fixture.pool)
            .await?,
        0
    );

    scarlett_runtime::events::ensure_schema(&fixture.pool).await?;
    assert_eq!(parked(fixture.pool.clone()).await?, expected);
    crate::units::observability_store::install(&fixture.pool).await?;
    let mut worker = tokio::task::JoinSet::new();
    worker.spawn(telemetry_settlement::run_drain(
        fixture.pool.clone(),
        stop.subscribe(),
        true,
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM scarlett.kickoff_telemetry_drain)",
            )
            .fetch_one(&fixture.pool)
            .await?
            {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;
    stop.send(true)?;
    tokio::time::timeout(Duration::from_secs(5), worker.join_next())
        .await?
        .ok_or("missing drain worker")??;
    let spans: Vec<(String, i64, i64)> = sqlx::query_as(
        r#"SELECT "spanType", (extract(epoch FROM "startedAtZ")*1000)::bigint,
               (extract(epoch FROM "endedAtZ")*1000)::bigint
           FROM public.scarlett_ai_spans WHERE "userId"='signed-in-user' AND "organizationId"='local'
             AND project_id=$1::uuid ORDER BY "parentSpanId" NULLS FIRST"#,
    )
    .bind(PROJECT)
    .fetch_all(&fixture.pool)
    .await?;
    assert_eq!(
        spans,
        [
            ("agent_run".to_owned(), STARTED, ENDED),
            ("model_generation".to_owned(), STARTED + 2, ENDED - 1)
        ]
    );
    let metrics: Vec<(String, i32)> = sqlx::query_as(
        "SELECT payload->>'name', (payload->>'value')::int FROM scarlett_observability_events
         WHERE kind='metric' AND payload->>'userId'='signed-in-user' ORDER BY payload->>'name'",
    )
    .fetch_all(&fixture.pool)
    .await?;
    assert_eq!(
        metrics,
        [
            ("scarlett_model_input_cache_read_tokens".to_owned(), 5),
            ("scarlett_model_output_reasoning_tokens".to_owned(), 2),
            ("scarlett_model_total_input_tokens".to_owned(), 13),
            ("scarlett_model_total_output_tokens".to_owned(), 7)
        ]
    );
    assert_eq!(telemetry_settlement::drain(&fixture.pool).await?, 0);
    Ok(())
}

async fn card_movable(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM factory_run_bindings rb \
         WHERE rb.org_id='local' AND rb.factory_project_id='p1' AND rb.work_item_id='work1' \
           AND rb.status='active' AND ( \
             EXISTS (SELECT 1 FROM factory_open_runs r \
                     WHERE r.binding_id=rb.id::text AND r.closed_at IS NULL) OR \
             EXISTS (SELECT 1 FROM factory_pending_starts p \
                     WHERE p.binding_id=rb.id::text AND p.status IN ('pending','retry','leased'))))",
    )
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn stop_before_open_retires_the_marked_binding() -> TestResult {
    let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&database.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let fixture = Fixture::reserved(pool, Some(database), "p1").await?;
    sqlx::query("UPDATE factory_run_bindings SET stop_requested_at=now() WHERE id=$1::uuid")
        .bind(BINDING)
        .execute(&fixture.pool)
        .await?;
    fixture
        .attempt(OWNER)
        .stop_before_provider(&fixture.pool, ENDED, "work1")
        .await?;
    let row: (String, String, String) = sqlx::query_as(
        "SELECT b.status, p.status, p.last_error FROM factory_run_bindings b
         JOIN factory_pending_starts p ON p.binding_id=b.id::text WHERE p.id=$1::uuid",
    )
    .bind(ID)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(
        row,
        (
            "revoked".into(),
            "failed".into(),
            "The run was stopped.".into()
        )
    );
    Ok(())
}

#[tokio::test]
async fn stop_during_setup_does_not_blame_the_environment() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture
        .attempt(OWNER)
        .stop_before_provider(&fixture.pool, ENDED, "work1")
        .await?;
    let row: (String, Option<String>, String) = sqlx::query_as(
        "SELECT e.outcome, e.failure_class, s.last_error FROM scarlett.event e
         JOIN factory_pending_starts s ON s.id=$1::uuid
         WHERE e.run_id=$2 AND e.kind='run_end'",
    )
    .bind(ID)
    .bind(FIRST)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(
        row,
        ("interrupted".into(), None, "The run was stopped.".into())
    );
    Ok(())
}

#[tokio::test]
async fn nonretryable_setup_failure_closes_open_run_exactly_once() -> TestResult {
    let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&database.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    scarlett_runtime::events::ensure_schema(&pool).await?;
    let id = "2e392c0e-b9e6-44c1-aa91-98ca2e8cde78";
    let binding = "3e392c0e-b9e6-44c1-aa91-98ca2e8cde78";
    let run_id = kickoff_run_id(id, 1);
    sqlx::query(
        "INSERT INTO factory_pending_starts
         (id, org_id, factory_project_id, binding_id, kickoff_key, message, status,
          attempts, claim_generation, available_at, lease_owner, lease_expires_at, created_at, updated_at)
         VALUES ($1::uuid, 'local', 'p1', $2, 'setup-failure-kickoff', 'execute', 'leased',
                 1, 1, now(), $3, now() + interval '1 minute', now(), now())",
    )
    .bind(id)
    .bind(binding)
    .bind(OWNER)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id,
             role, thread_id, resource_id, session_id, branch, status, created_at)
         VALUES ($1::uuid, 'local', 'p1', 'work1', 'work', 'test-thread', 'test-thread',
                 'test-thread', 'fixture', 'active', now())",
    )
    .bind(binding)
    .execute(&pool)
    .await?;
    let record = PendingStart {
        id: id.into(),
        org_id: "local".into(),
        factory_project_id: "p1".into(),
        binding_id: binding.into(),
        message: Some("execute".into()),
        kickoff_key: "setup-failure-kickoff".into(),
        attempts: 1,
    };
    let attempt = Attempt {
        record: &record,
        owner: OWNER,
    };
    attempt
        .open(
            &pool,
            &FactoryOpenRun {
                kickoff_id: run_id.clone(),
                binding_id: binding.into(),
                role: "work".into(),
                started_by: "local".into(),
                org_id: "local".into(),
                factory_project_id: "p1".into(),
                work_item_id: "work1".into(),
                work_item_name: None,
                session_id: "test-thread".into(),
                thread_id: "test-thread".into(),
                branch: "fixture".into(),
                owner_id: Some(OWNER.into()),
                heartbeat_at: Some(STARTED),
                started_at: Some(STARTED),
            },
            STARTED,
            None,
        )
        .await?;
    assert!(!card_movable(&pool).await?);

    let disposition = super::super::reject_nonretryable_setup(&attempt, &pool).await;
    assert!(matches!(disposition, Ok(PendingStartDisposition::Settled)));

    let (end_reason, ended_at, closed_at) =
        sqlx::query_as::<_, (Option<String>, Option<i64>, Option<i64>)>(
            "SELECT end_reason, ended_at, closed_at FROM factory_open_runs WHERE kickoff_id=$1",
        )
        .bind(&run_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(end_reason.as_deref(), Some(RunOutcome::Error.code()));
    assert!(ended_at.is_some() && closed_at.is_some());
    let (status, code) = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT status, failure_code FROM factory_pending_starts WHERE id=$1::uuid",
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "failed");
    assert_eq!(
        code.as_deref(),
        Some(FailureCode::RunConfigurationInvalid.as_str())
    );
    assert!(card_movable(&pool).await?);
    let run_ends = || async {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT failure_class FROM scarlett.event WHERE run_id=$1 AND kind='run_end'",
        )
        .bind(&run_id)
        .fetch_all(&pool)
        .await
    };
    let environment = vec![Some(FailureClass::EnvFailure.code().to_owned())];
    assert_eq!(run_ends().await?, environment);

    assert!(
        super::super::reject_nonretryable_setup(&attempt, &pool)
            .await
            .is_err()
    );
    if let Ok((tx, _)) = attempt.resume(&pool, RESUMED, false).await {
        tx.commit().await?;
    }
    assert_eq!(run_ends().await?, environment);
    let (end_reason, closed_at) = sqlx::query_as::<_, (Option<String>, Option<i64>)>(
        "SELECT end_reason, closed_at FROM factory_open_runs WHERE kickoff_id=$1",
    )
    .bind(&run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(end_reason.as_deref(), Some(RunOutcome::Error.code()));
    assert!(closed_at.is_some());
    let status: String =
        sqlx::query_scalar("SELECT status FROM factory_pending_starts WHERE id=$1::uuid")
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "failed");
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_never_retries_a_run_that_spent_its_allowance() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let mut meter = TurnMeter::default();
    meter.failure = Some(FailureClass::ModelCapability);
    meter.allowance_spent = true;
    fixture
        .stage(super::super::metered_end(&meter, RunOutcome::Error))
        .await?;
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Settled);
    let settled: (String, i32, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT status, attempts, failure_code, last_error
         FROM factory_pending_starts WHERE id=$1::uuid",
    )
    .bind(ID)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(
        settled,
        (
            "failed".into(),
            1,
            Some("run_allowance_spent".into()),
            Some("Agent used up its model allowance before finishing".into()),
        )
    );
    Ok(())
}

#[tokio::test]
async fn kickoff_settlement_distinguishes_current_provider_failure_from_next_attempt() -> TestResult
{
    let mut fixture = Fixture::start().await?;
    fixture
        .stage(RunEnd {
            failure: Some(FailureClass::EnvFailure),
            ..bare_end(RunOutcome::Error)
        })
        .await?;
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Settled);
    assert_eq!(fixture.pending().await?, ("retry".into(), 1, None));
    let current_owner = fixture.claim(2).await?;
    assert_eq!(fixture.recover(&current_owner).await?, Recovery::Start);
    assert_eq!(
        fixture.stored().await?,
        (
            json!([OWNER, "error", ENDED, ENDED]),
            vec![json!([
                "run:factory-kickoff:0e392c0e-b9e6-44c1-aa91-98ca2e8cde78:1:end",
                1,
                "local",
                "p1",
                "work1",
                "build",
                ENDED,
                "error",
                null,
                null,
                null,
                "env_failure"
            ])],
            false,
        )
    );
    Ok(())
}

/// Runs the production dispatcher, with every maintenance lane, over a finished
/// run whose settlement was deferred, a fresh start, a failed start awaiting
/// its retry, and one decision for each of a finished and a missing run.
#[tokio::test]
async fn paused_dispatcher_settles_a_deferred_run_and_starts_nothing() -> TestResult {
    const FRESH: &str = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde71";
    const RETRY: &str = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde72";
    const FINISHED: &str = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde73";
    const WAITING: &str = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde74";
    type Row = (String, String, i32, i64);

    async fn rows(pool: &PgPool) -> Result<Vec<Row>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id::text, status, attempts, claim_generation FROM factory_pending_starts
             UNION ALL
             SELECT id::text, status, attempts, claim_generation FROM factory_deferred_decisions
             ORDER BY 1",
        )
        .fetch_all(pool)
        .await
    }
    async fn until(pool: &PgPool, ready: impl Fn(&[Row]) -> bool) -> Result<Vec<Row>, String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let found = rows(pool).await.map_err(|error| error.to_string())?;
            if ready(&found) {
                return Ok(found);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(format!("rows never settled: {found:?}"));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    let mut fixture = Fixture::start().await?;
    fixture.stage(bare_end(RunOutcome::Complete)).await?;
    let pool = &fixture.pool;
    for sql in [
        // What `settlement_failure` leaves behind: receipt stored, start deferred.
        format!(
            "UPDATE factory_pending_starts SET status='pending', attempts=0,
                 kickoff_key='decision:{FINISHED}:0', lease_owner=NULL, lease_expires_at=NULL"
        ),
        format!(
            "INSERT INTO factory_pending_starts SELECT (jsonb_populate_record(s, jsonb_build_object(
                 'id', v.id, 'status', v.status, 'attempts', v.attempts, 'claim_generation', 0,
                 'kickoff_key', v.id))).*
             FROM factory_pending_starts s,
                  (VALUES ('{FRESH}','pending',0), ('{RETRY}','retry',1)) v(id, status, attempts)"
        ),
        format!(
            "INSERT INTO factory_open_runs SELECT (jsonb_populate_record(r, jsonb_build_object(
                 'kickoff_id', 'factory-kickoff:{RETRY}:1', 'end_reason', 'error',
                 'ended_at', {ENDED}, 'closed_at', {ENDED}))).*
             FROM factory_open_runs r"
        ),
        format!(
            "INSERT INTO factory_deferred_decisions
                 (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key,
                  causal_chain, decision, status, attempts, available_at, approved_at, created_at, updated_at)
             SELECT id::uuid, 'local', 'p1', 'eval', 'work1', id, '[]',
                    '{{\"type\":\"sendMessage\",\"message\":\"go\"}}', 'pending', 0, now(), now(), now(), now()
             FROM (VALUES ('{FINISHED}'), ('{WAITING}')) v(id)"
        ),
    ] {
        sqlx::query(&sql).execute(pool).await?;
    }

    let pause_dir = tempfile::tempdir()?;
    let pause_file = pause_dir.path().join("pause");
    std::fs::write(&pause_file, b"")?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(
        &fixture._database.as_ref().ok_or("missing replay db")?.url(),
    );
    storage.dispatch_pause =
        scarlett_runtime::dispatcher::pause::DispatchPause::at(pause_file.clone());
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let dispatcher = tokio::spawn(Runtime::new(storage.pool.clone(), shutdown.clone()).run(
        storage,
        Default::default(),
        shutdown,
    ));

    let status = |rows: &[Row], id: &str, expected: &str| {
        rows.iter().any(|row| row.0 == id && row.1 == expected)
    };
    until(pool, |rows| {
        status(rows, ID, "sent") && status(rows, FINISHED, "succeeded")
    })
    .await?;
    // Give every lane further polls in which it could start something.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let held = rows(pool).await?;
    for expected in [
        (FRESH, "pending", 0),
        (RETRY, "retry", 1),
        (WAITING, "pending", 0),
    ] {
        let row = held
            .iter()
            .find(|row| row.0 == expected.0)
            .ok_or("row disappeared")?;
        assert_eq!((row.0.as_str(), row.1.as_str(), row.2), expected);
        assert_eq!(row.3, 0, "{} was claimed while paused", row.0);
    }
    let (run, ends, has_receipt) = fixture.stored().await?;
    assert_eq!(run, json!([OWNER, "complete", ENDED, ENDED]));
    assert_eq!(ends.len(), 1);
    assert!(!has_receipt);
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_open_runs")
        .fetch_one(pool)
        .await?;
    assert_eq!(runs, 2, "a paused dispatcher opened a run");

    // Only the switch held them: every one is claimed once the file is gone.
    std::fs::remove_file(&pause_file)?;
    until(pool, |rows| rows.iter().all(|row| row.3 > 0)).await?;
    stop.send(true)?;
    tokio::time::timeout(Duration::from_secs(20), dispatcher).await??;
    Ok(())
}

/// A claim made just before the pause must not go on to open a run.
#[tokio::test]
async fn a_start_claimed_before_the_pause_is_deferred_without_opening_a_run() -> TestResult {
    let mut fixture = Fixture::start().await?;
    sqlx::query("DELETE FROM factory_open_runs")
        .execute(&fixture.pool)
        .await?;
    let owner = fixture.claim(1).await?;
    let pause_dir = tempfile::tempdir()?;
    let pause_file = pause_dir.path().join("pause");
    std::fs::write(&pause_file, b"")?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(
        &fixture._database.as_ref().ok_or("missing replay db")?.url(),
    );
    storage.dispatch_pause = scarlett_runtime::dispatcher::pause::DispatchPause::at(pause_file);
    let (_stop, shutdown) = tokio::sync::watch::channel(false);
    let effects = Effects {
        runtime: Runtime::new(fixture.pool.clone(), shutdown),
        storage,
        feed: Default::default(),
        owner: owner.clone(),
    };
    let result = effects
        .run(fixture.record.clone(), &owner)
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert!(
        matches!(result, PendingStartDisposition::Defer { .. }),
        "{result:?}"
    );
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_open_runs")
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(runs, 0);
    Ok(())
}

async fn publication_events(fixture: &Fixture) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT detail FROM scarlett.event WHERE run_id=$1 AND kind='publish' ORDER BY id",
    )
    .bind(FIRST)
    .fetch_all(&fixture.pool)
    .await
}

#[tokio::test]
async fn publication_recovery_without_a_seal_settles_the_interrupted_attempt() -> TestResult {
    let mut fixture = Fixture::start().await?;
    assert_eq!(fixture.recover_with(OWNER, published).await?, Recovery::Settled);
    assert_eq!(fixture.pending().await?, ("failed".into(), 1, None));
    let (run, ends, receipt) = fixture.stored().await?;
    assert_eq!(run[0], OWNER);
    assert!(run[1].is_null());
    assert!(run[2].is_null());
    assert!(run[3].as_i64().is_some());
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0][7], "unknown");
    assert!(!receipt);
    assert!(publication_events(&fixture).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn publication_recovery_replays_an_accepted_push_exactly_once() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    assert_eq!(
        fixture.recover_with(OWNER, published).await?,
        Recovery::Complete(FIRST.into())
    );
    assert_eq!(fixture.pending().await?, ("leased".into(), 1, Some(OWNER.into())));
    let (run, ends, receipt) = fixture.stored().await?;
    assert_eq!(run, json!([OWNER, "complete", RESUMED, RESUMED]));
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0][6], RESUMED);
    assert_eq!(ends[0][7], "complete");
    assert!(!receipt);
    assert_eq!(
        publication_events(&fixture).await?,
        vec![json!({
            "kind": "candidate_branch",
            "repository": "https://git.example/repo.git",
            "branch": "candidate",
            "commit": REVISION,
            "tree": TREE,
        })]
    );
    let snapshot = fixture.stored().await?;
    assert_eq!(
        fixture.recover_with(OWNER, retry).await?,
        Recovery::Complete(FIRST.into())
    );
    assert_eq!(fixture.stored().await?, snapshot);
    assert_eq!(publication_events(&fixture).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn protected_publication_recovery_acknowledges_the_sealed_effect() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let effect_id = "a".repeat(64);
    let parent = "3333333333333333333333333333333333333333";
    sqlx::query(
        "INSERT INTO scarlett_protected_publication_effects
         (effect_id, task_id, generation, repository, destination, candidate_branch,
          expected_previous, tree, candidate_commit, message, author_id, approver_id, outcome)
         VALUES ($1, $2, 1, $3, 'refs/heads/main', 'candidate', $4, $5, $6,
                 'integrate', 'author', 'approver', 'prepared')",
    )
    .bind(&effect_id)
    .bind(ID)
    .bind("https://git.example/repo.git")
    .bind(parent)
    .bind(TREE)
    .bind(REVISION)
    .execute(&fixture.pool)
    .await?;
    let identity = super::super::super::run_outcome::AttemptIdentity {
        pending_start_id: ID.into(),
        run_id: FIRST.into(),
        org_id: "local".into(),
        factory_project_id: "p1".into(),
        binding_id: BINDING.into(),
        work_item_id: "work1".into(),
        role: "build".into(),
        session_id: "session1".into(),
        thread_id: "thread1".into(),
        resource_id: "p1".into(),
        logical_turn_id: "turn1".into(),
        lease_owner: OWNER.into(),
        attempt_ordinal: 1,
        claim_generation: 1,
    };
    let mut effect = publication_effect();
    effect.target = "refs/heads/main".into();
    assert!(
        super::super::super::publication_receipt::seal(
            &fixture.pool,
            &identity,
            &sealed(effect, Some(&effect_id)),
        )
        .await?
    );
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    let current_owner = fixture.claim(1).await?;
    assert_eq!(
        fixture.recover_with(&current_owner, published).await?,
        Recovery::Complete(FIRST.into())
    );
    let protected: (String, String, bool) = sqlx::query_as(
        "SELECT outcome, candidate_commit, published_at IS NOT NULL
         FROM scarlett_protected_publication_effects WHERE effect_id=$1",
    )
    .bind(&effect_id)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(protected, ("published".into(), REVISION.into(), true));
    let checks: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT check_kind, source_repository_id, baseline_revision, verified_branch FROM scarlett_post_merge_checks
         WHERE org_id='local' AND project_id='p1' AND merge_commit_sha=$1 ORDER BY check_kind",
    ).bind(REVISION).fetch_all(&fixture.pool).await?;
    assert_eq!(checks, ["benchmark", "mutation", "specification"].map(|kind|
        (kind.into(), "repo1".into(), PARENT.into(), "main".into())));
    assert_eq!(
        publication_events(&fixture).await?,
        vec![json!({
            "kind": "protected_integration",
            "repository": "https://git.example/repo.git",
            "branch": "main",
            "commit": REVISION,
            "tree": TREE,
        })]
    );
    assert!(!fixture.stored().await?.2);
    Ok(())
}

#[tokio::test]
async fn unconfirmed_provider_recovers_a_sealed_publication() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    assert_eq!(
        fixture
            .attempt(OWNER)
            .settle_unconfirmed_provider_with(
                &fixture.pool,
                RESUMED,
                false,
                None,
                published,
                published,
            )
            .await?,
        Recovery::Complete(FIRST.into())
    );
    assert_eq!(fixture.stored().await?.1.len(), 1);
    assert_eq!(publication_events(&fixture).await?.len(), 1);
    assert!(!fixture.stored().await?.2);
    Ok(())
}

#[tokio::test]
async fn publication_recovery_defers_an_unreachable_remote_without_settling() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    fixture.stage(bare_end(RunOutcome::Complete)).await?;
    assert!(matches!(
        fixture
            .attempt(OWNER)
            .resume_with(&fixture.pool, RESUMED, false, retry, published)
            .await,
        Err(Error::PublicationUnreachable)
    ));
    assert_eq!(
        fixture.stored().await?,
        (json!([OWNER, null, null, null]), vec![], true)
    );
    assert!(publication_events(&fixture).await?.is_empty());
    assert_eq!(fixture.pending().await?, ("leased".into(), 1, Some(OWNER.into())));
    assert_eq!(
        fixture.recover_with(OWNER, published).await?,
        Recovery::Complete(FIRST.into())
    );
    Ok(())
}

#[tokio::test]
async fn publication_probe_runs_outside_the_claim_transaction() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    let started = std::time::Instant::now();
    let attempt = fixture.attempt(OWNER);
    let recovery = attempt.resume_with(&fixture.pool, RESUMED, false, slow_published, published);
    tokio::pin!(recovery);
    tokio::select! {
        _ = &mut recovery => panic!("recovery finished before the slow probe started"),
        _ = SLOW_PROBE_STARTED.notified() => {}
    }
    tokio::time::timeout(
        Duration::from_secs(1),
        sqlx::query("UPDATE factory_pending_starts SET updated_at=updated_at WHERE id=$1::uuid")
            .bind(ID)
            .execute(&fixture.pool),
    )
    .await??;
    let (tx, result) = recovery.await?;
    tx.commit().await?;
    assert_eq!(result, Recovery::Complete(FIRST.into()));
    assert!(started.elapsed() >= Duration::from_secs(5));
    assert_eq!(publication_events(&fixture).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn publication_recovery_revalidates_a_receipt_changed_during_the_probe() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    let snapshot = fixture.stored().await?;
    let attempt = fixture.attempt(OWNER);
    let recovery = attempt.resume_with(&fixture.pool, RESUMED, false, changing_published, published);
    tokio::pin!(recovery);
    tokio::select! {
        _ = &mut recovery => panic!("recovery finished before the probe started"),
        _ = CHANGING_PROBE_STARTED.notified() => {}
    }
    sqlx::query("UPDATE factory_publication_receipts SET revision=$2 WHERE run_id=$1")
        .bind(FIRST)
        .bind("3333333333333333333333333333333333333333")
        .execute(&fixture.pool)
        .await?;
    CHANGING_PROBE_RELEASE.notify_one();
    assert!(matches!(
        recovery.await,
        Err(Error::PublicationUnreachable)
    ));
    assert_eq!(fixture.stored().await?, snapshot);
    assert_eq!(fixture.pending().await?, ("leased".into(), 1, Some(OWNER.into())));
    assert!(publication_events(&fixture).await?.is_empty());
    sqlx::query("UPDATE factory_publication_receipts SET revision=$2 WHERE run_id=$1")
        .bind(FIRST)
        .bind(REVISION)
        .execute(&fixture.pool)
        .await?;
    assert_eq!(
        fixture.recover_with(OWNER, published).await?,
        Recovery::Complete(FIRST.into())
    );
    Ok(())
}

#[tokio::test]
async fn publication_recovery_rejects_a_lost_lease_before_probing() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    let current_owner = fixture.claim(1).await?;
    assert!(matches!(
        fixture.recover_with(OWNER, published).await,
        Err(Error::OwnershipLost)
    ));
    assert_eq!(
        fixture.stored().await?,
        (json!([OWNER, null, null, null]), vec![], false)
    );
    assert!(publication_events(&fixture).await?.is_empty());
    assert_eq!(
        fixture.recover_with(&current_owner, published).await?,
        Recovery::Complete(FIRST.into())
    );
    assert_eq!(publication_events(&fixture).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn publication_seal_is_idempotent_and_fenced_to_the_live_lease() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    let identity = super::super::super::run_outcome::AttemptIdentity {
        pending_start_id: ID.into(),
        run_id: FIRST.into(),
        org_id: "local".into(),
        factory_project_id: "p1".into(),
        binding_id: BINDING.into(),
        work_item_id: "work1".into(),
        role: "build".into(),
        session_id: "session1".into(),
        thread_id: "thread1".into(),
        resource_id: "p1".into(),
        logical_turn_id: "turn1".into(),
        lease_owner: OWNER.into(),
        attempt_ordinal: 1,
        claim_generation: 1,
    };
    assert!(
        !super::super::super::publication_receipt::seal(
            &fixture.pool,
            &identity,
            &sealed(publication_effect(), None),
        )
        .await?
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_publication_receipts")
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(count, 1);
    sqlx::query("UPDATE factory_publication_receipts SET parent=NULL, objects=NULL WHERE run_id=$1")
        .bind(FIRST)
        .execute(&fixture.pool)
        .await?;
    fixture.seal().await?;
    let provenance: (String, Vec<u8>) = sqlx::query_as(
        "SELECT parent, objects FROM factory_publication_receipts WHERE run_id=$1",
    )
    .bind(FIRST)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(provenance, (PARENT.into(), OBJECTS.to_vec()));
    let mut moved = sealed(publication_effect(), None);
    moved.parent = "5555555555555555555555555555555555555555".into();
    assert!(
        !super::super::super::publication_receipt::seal(
            &fixture.pool,
            &identity,
            &moved,
        )
        .await?
    );
    let mut moved = publication_effect();
    moved.revision = "3333333333333333333333333333333333333333".into();
    assert!(
        !super::super::super::publication_receipt::seal(
            &fixture.pool,
            &identity,
            &sealed(moved, None),
        )
        .await?
    );
    fixture.claim(1).await?;
    assert!(
        !super::super::super::publication_receipt::seal(
            &fixture.pool,
            &identity,
            &sealed(publication_effect(), None),
        )
        .await?
    );
    let stored: (String, String) = sqlx::query_as(
        "SELECT revision, parent FROM factory_publication_receipts WHERE run_id=$1",
    )
    .bind(FIRST)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(stored, (REVISION.into(), PARENT.into()));
    Ok(())
}

#[tokio::test]
async fn recovery_holds_the_verifier_enrollment_until_delivery_finishes() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    let attempt = fixture.attempt(OWNER);
    let recovery = attempt.resume_with(&fixture.pool, RESUMED, false, finish, changing_finished);
    tokio::pin!(recovery);
    tokio::select! {
        _ = &mut recovery => panic!("recovery finished before delivery started"),
        _ = CHANGING_FINISH_STARTED.notified() => {}
    }
    let locked = sqlx::query(
        "SELECT enrollment_id FROM public.scarlett_worker_identities
         WHERE enrollment_id=$1 FOR NO KEY UPDATE NOWAIT",
    ).bind(ENROLLMENT).fetch_one(&fixture.pool).await;
    CHANGING_FINISH_RELEASE.notify_one();
    assert!(matches!(locked, Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("55P03")));
    let (tx, outcome) = recovery.await?;
    assert_eq!(outcome, Recovery::Complete(FIRST.into()));
    tx.commit().await?;
    Ok(())
}

#[tokio::test]
async fn verifier_revocation_blocks_sealing_and_unfinished_recovery() -> TestResult {
    use scarlett_runtime::pg::worker_keys::{register_worker_key, revoke_worker_key};

    let mut sealed_before = Fixture::start().await?;
    sealed_before.seal().await?;
    sealed_before.stage(bare_end(RunOutcome::Error)).await?;
    assert!(revoke_worker_key(&sealed_before.pool, "p1", VERIFIER, 2).await?);
    register_worker_key(&sealed_before.pool, "p1", VERIFIER, &[8u8; 32], 3).await?;
    assert!(matches!(
        sealed_before.recover_finishing(OWNER, finish, finished).await,
        Err(Error::PublicationVerifierInactive)
    ));
    assert!(publication_events(&sealed_before).await?.is_empty());
    assert_eq!(
        sealed_before.recover_with(OWNER, published).await?,
        Recovery::Complete(FIRST.into()),
    );

    let revoked_before = Fixture::start().await?;
    assert!(revoke_worker_key(&revoked_before.pool, "p1", VERIFIER, 2).await?);
    assert!(!revoked_before.try_seal(None).await?);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_publication_receipts")
        .fetch_one(&revoked_before.pool).await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn publication_recovery_finishes_a_target_absent_publication() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    assert_eq!(
        fixture.recover_finishing(OWNER, finish, finished).await?,
        Recovery::Complete(FIRST.into())
    );
    assert_eq!(fixture.pending().await?, ("leased".into(), 1, Some(OWNER.into())));
    let (run, ends, receipt) = fixture.stored().await?;
    assert_eq!(run, json!([OWNER, "complete", RESUMED, RESUMED]));
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0][7], "complete");
    assert!(!receipt);
    assert_eq!(publication_events(&fixture).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn publication_recovery_refuses_a_conflicting_target() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    let snapshot = fixture.stored().await?;
    assert!(matches!(
        fixture.recover_finishing(OWNER, finish, finish_conflict).await,
        Err(Error::PublicationConflict)
    ));
    assert_eq!(fixture.stored().await?, snapshot);
    assert!(publication_events(&fixture).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn publication_recovery_refuses_a_conflict_reported_before_the_finish() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    let snapshot = fixture.stored().await?;
    assert!(matches!(
        fixture.recover_finishing(OWNER, conflicting, finished).await,
        Err(Error::PublicationConflict)
    ));
    assert_eq!(fixture.stored().await?, snapshot);
    assert!(publication_events(&fixture).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn publication_recovery_defers_an_unreachable_finish() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    let snapshot = fixture.stored().await?;
    assert!(matches!(
        fixture.recover_finishing(OWNER, finish, finish_retry).await,
        Err(Error::PublicationUnreachable)
    ));
    assert_eq!(fixture.stored().await?, snapshot);
    assert_eq!(fixture.pending().await?, ("leased".into(), 1, Some(OWNER.into())));
    assert!(publication_events(&fixture).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn publication_recovery_revalidates_a_receipt_changed_during_the_finish() -> TestResult {
    let mut fixture = Fixture::start().await?;
    fixture.seal().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    let snapshot = fixture.stored().await?;
    let attempt = fixture.attempt(OWNER);
    let recovery = attempt.resume_with(&fixture.pool, RESUMED, false, finish, moving_finished);
    tokio::pin!(recovery);
    tokio::select! {
        _ = &mut recovery => panic!("recovery finished before the finish started"),
        _ = MOVING_FINISH_STARTED.notified() => {}
    }
    sqlx::query("UPDATE factory_publication_receipts SET revision=$2 WHERE run_id=$1")
        .bind(FIRST)
        .bind("3333333333333333333333333333333333333333")
        .execute(&fixture.pool)
        .await?;
    MOVING_FINISH_RELEASE.notify_one();
    assert!(matches!(
        recovery.await,
        Err(Error::PublicationUnreachable)
    ));
    assert_eq!(fixture.stored().await?, snapshot);
    assert_eq!(fixture.pending().await?, ("leased".into(), 1, Some(OWNER.into())));
    assert!(publication_events(&fixture).await?.is_empty());
    Ok(())
}
