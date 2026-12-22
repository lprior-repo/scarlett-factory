use std::cell::Cell;

use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_core::contracts::factory_dispatch_settle::Settled;
use scarlett_runtime::pg::factory_dispatch_leases::{DecisionClaim, claim_supported_decisions};
use scarlett_runtime::pg::factory_dispatch_settle::Outcome;
use serde_json::json;

use super::super::factory_decision_kickoff::LOSE_REGISTRATION_REPLY;
use super::super::factory_scarlett_api_agent_controller::test_support::storage_at;
use super::*;

const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const ITEM: &str = "a1000000-0000-4000-8000-000000000002";
const ID: &str = "a1000000-0000-4000-8000-000000000003";
const BINDING: &str = "a1000000-0000-4000-8000-000000000004";
const KEY: &str = "decision:a1000000-0000-4000-8000-000000000003:0";
const OWNER: &str = "factory:registration-test";

type Child = (String, String, String, Option<String>);

const SEED: &str = "
    WITH project AS (
        INSERT INTO factory_projects (id, org_id, created_by, name, default_model_id, created_at, updated_at)
        VALUES ($1::uuid, 'local', 'local', 'Registration test', 'fixture-model', now(), now())
        RETURNING id
    ), work AS (
        INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
        SELECT $2::uuid, 'local', id::text, 'Registration test work', now(), now() FROM project
        RETURNING id, factory_project_id
    ), card AS (
        INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id,
            board, stages, stage_history, sessions, created_by, created_at, updated_at)
        SELECT id, 'local', factory_project_id, id::text, 'work', '[]', '[]', '{}', 'local', now(), now() FROM work
    ), skill AS (
        INSERT INTO factory_skill_overrides (id, org_id, factory_project_id, skill_name,
            content, base_hash, kind, updated_by, updated_at)
        SELECT gen_random_uuid(), 'local', id::text, 'registration-fixture',
            E'---\nname: registration-fixture\ndescription: Registration test\n---\nTest instructions.',
            '', 'created', 'local', now() FROM project
    ) INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id,
        work_item_id, evaluation_id, idempotency_key, causal_chain, decision, status,
        attempts, available_at, approved_at, created_at, updated_at)
    SELECT $3::uuid, 'local', factory_project_id, id::text, 'registration', 'registration', '[]',
        $4::jsonb, 'pending', 0, now() - interval '1 second', now(), now(), now() FROM work";

struct Fixture {
    effects: Effects,
    _db: ReplayDb,
}

impl Fixture {
    async fn new(decision: Value) -> Result<Self, DispatchError> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        let pool = &storage.pool;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::query(SEED)
            .bind(PROJECT)
            .bind(ITEM)
            .bind(ID)
            .bind(decision)
            .execute(pool)
            .await?;
        let (_, shutdown) = watch::channel(false);
        Ok(Self {
            effects: Effects {
                runtime: Runtime::new(pool.clone(), shutdown),
                storage,
                feed: Arc::new(Feed::default()),
                owner: OWNER.to_owned(),
            },
            _db: db,
        })
    }

    fn pool(&self) -> &PgPool {
        &self.effects.storage.pool
    }

    async fn seed_binding(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id,
                work_item_id, role, thread_id, resource_id, session_id, branch, status, created_at)
            VALUES ($1::uuid, 'local', $2, $3, 'work', 'test-thread', 'test-thread',
                'test-thread', 'fixture', 'active', now())",
        )
        .bind(BINDING)
        .bind(PROJECT)
        .bind(ITEM)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    async fn claim(&self, now: i64) -> Result<DeferredDecisionRow, DispatchError> {
        let claim = DecisionClaim {
            lease: LeaseClaim {
                owner_id: OWNER,
                now_ms: now,
                lease_expires_at_ms: now + LEASE_MS,
                limit: 1,
            },
            lane: None,
        };
        claim_supported_decisions(self.pool(), claim, "local")
            .await?
            .pop()
            .ok_or_else(|| "decision not claimed".into())
    }

    async fn dispatch(
        &self,
        row: &DeferredDecisionRow,
        now: i64,
    ) -> Result<Outcome, DispatchError> {
        dispatch_decision(
            &PgDecisionStore { pool: self.pool() },
            &self.effects,
            row,
            DispatchAttempt {
                owner_id: row.lease_owner.as_deref().ok_or("missing claim owner")?,
                cycle_now_ms: now,
                clock: &SystemClock,
                lease_ms: LEASE_MS,
            },
        )
        .await
        .map_err(|error| format!("{error:?}").into())
    }

    async fn state(&self) -> Result<(String, i32, i32), sqlx::Error> {
        sqlx::query_as(
            "SELECT status, delivery_generation, attempts
                        FROM factory_deferred_decisions WHERE id = $1::uuid",
        )
        .bind(ID)
        .fetch_one(self.pool())
        .await
    }

    async fn children(&self) -> Result<Vec<Child>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id::text, kickoff_key, binding_id, message
                        FROM factory_pending_starts ORDER BY kickoff_key",
        )
        .fetch_all(self.pool())
        .await
    }
}

fn send() -> Value {
    json!({"type":"sendMessage", "role":"work", "message":"deliver once"})
}

fn invoke() -> Value {
    json!({"type":"invokeSkill", "role":"work", "skillName":"registration-fixture"})
}

fn next(outcome: Outcome) -> i64 {
    let Outcome::Settled(Settled::Postponed { available_at_ms }) = outcome else {
        panic!("expected stable-generation postponement, got {outcome:?}");
    };
    available_at_ms
}

async fn commit_reply_lost(fixture: &Fixture) -> Result<(), DispatchError> {
    let now = SystemClock::now_ms();
    let row = fixture.claim(now).await?;
    let available_at_ms = next(
        LOSE_REGISTRATION_REPLY
            .scope(Cell::new(true), fixture.dispatch(&row, now))
            .await?,
    );
    assert_eq!(fixture.state().await?, ("pending".into(), 0, 0));
    let original = fixture.children().await?;
    let [(child, key, _, _)] = original.as_slice() else {
        return Err("commit did not persist exactly one child".into());
    };
    assert_eq!(key, KEY);

    let resumed = fixture.claim(available_at_ms).await?;
    assert_ne!(resumed.lease_owner, row.lease_owner);
    let available_at_ms = next(fixture.dispatch(&resumed, available_at_ms).await?);
    assert_eq!(fixture.children().await?, original);

    sqlx::query("UPDATE factory_pending_starts SET status = 'sent' WHERE id = $1::uuid")
        .bind(child)
        .execute(fixture.pool())
        .await?;
    let resumed = fixture.claim(available_at_ms).await?;
    assert_eq!(
        fixture.dispatch(&resumed, available_at_ms).await?,
        Outcome::Completed
    );
    assert_eq!(fixture.state().await?, ("succeeded".into(), 0, 1));
    assert_eq!(fixture.children().await?, original);
    Ok(())
}

#[tokio::test]
async fn send_registration_recovers_lost_commit_reply() -> Result<(), DispatchError> {
    let fixture = Fixture::new(send()).await?;
    fixture.seed_binding().await?;
    commit_reply_lost(&fixture).await?;
    let children = fixture.children().await?;
    assert_eq!(children[0].2, BINDING);
    assert_eq!(children[0].3.as_deref(), Some("deliver once"));
    Ok(())
}

#[tokio::test]
async fn failed_registered_child_fails_decision_without_restarting_it() -> Result<(), DispatchError>
{
    let fixture = Fixture::new(invoke()).await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts
         (id, org_id, factory_project_id, binding_id, kickoff_key, message, status,
          attempts, available_at, created_at, updated_at)
         VALUES (gen_random_uuid(), 'local', $1, $2, $3, 'Test instructions.', 'failed',
                 1, now(), now(), now())",
    )
    .bind(PROJECT)
    .bind(BINDING)
    .bind(KEY)
    .execute(fixture.pool())
    .await?;
    let child_before = fixture.children().await?;
    assert_eq!(child_before.len(), 1);
    assert_eq!(child_before[0].1, KEY);

    let now = SystemClock::now_ms();
    let row = fixture.claim(now).await?;
    let Outcome::Settled(Settled::Failed(failure)) = fixture.dispatch(&row, now).await? else {
        return Err("an exhausted registered child should fail its decision".into());
    };
    assert!(failure.terminal);
    assert_eq!(failure.code.as_str(), "run_failed");
    assert_eq!(
        failure.last_error,
        "Factory provider run exhausted its retries"
    );

    let state: (String, i32, i32, i32, Option<String>, Option<String>, bool) = sqlx::query_as(
        "SELECT status, delivery_generation, attempts, failure_occurrence,
                failure_code, last_error, completed_at IS NOT NULL
         FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(ID)
    .fetch_one(fixture.pool())
    .await?;
    assert_eq!(
        state,
        (
            "failed".into(),
            0,
            1,
            1,
            Some("run_failed".into()),
            Some("Factory provider run exhausted its retries".into()),
            true,
        )
    );
    assert_eq!(fixture.children().await?, child_before);
    let child_status: String =
        sqlx::query_scalar("SELECT status FROM factory_pending_starts WHERE kickoff_key = $1")
            .bind(KEY)
            .fetch_one(fixture.pool())
            .await?;
    assert_eq!(child_status, "failed");
    Ok(())
}

#[tokio::test]
async fn invoke_registration_recovers_lost_commit_reply() -> Result<(), DispatchError> {
    let fixture = Fixture::new(invoke()).await?;
    commit_reply_lost(&fixture).await?;
    let saved: (i32, String, String, Option<String>) = sqlx::query_as(
        "SELECT b.revision, v.version, t.metadata->>'factoryWorkItemId', s.message
         FROM factory_board_items b
         JOIN factory_board_versions v USING (org_id, factory_project_id)
         JOIN factory_run_bindings r ON r.work_item_id = b.id::text AND r.status = 'active'
         JOIN scarlett_threads t ON t.id = r.thread_id
         JOIN factory_pending_starts s ON s.binding_id = r.id::text
         WHERE b.id = $1::uuid",
    )
    .bind(ITEM)
    .fetch_one(fixture.pool())
    .await?;
    assert_eq!(saved.0, 2, "registration only updated the card once");
    assert!(!saved.1.is_empty());
    assert_eq!(saved.2, ITEM);
    assert_eq!(saved.3.as_deref(), Some("Test instructions."));
    Ok(())
}

#[tokio::test]
async fn invoke_registration_retries_board_version_contention_under_the_same_key()
-> Result<(), DispatchError> {
    let fixture = Fixture::new(invoke()).await?;
    let now = SystemClock::now_ms();
    let row = fixture.claim(now).await?;
    let mut lock = fixture.pool().begin().await?;
    sqlx::query("LOCK TABLE factory_board_versions IN SHARE MODE")
        .execute(&mut *lock)
        .await?;
    let available_at_ms =
        next(tokio::time::timeout(Duration::from_secs(5), fixture.dispatch(&row, now)).await??);
    assert_eq!(fixture.state().await?, ("pending".into(), 0, 0));
    assert!(
        fixture.children().await?.is_empty(),
        "contended registration must roll back"
    );
    let state: (i32, i64) = sqlx::query_as(
        "SELECT revision, (SELECT count(*) FROM factory_run_bindings)
         FROM factory_board_items WHERE id = $1::uuid",
    )
    .bind(ITEM)
    .fetch_one(fixture.pool())
    .await?;
    assert_eq!(
        state,
        (1, 0),
        "the card update and binding must roll back too"
    );
    lock.rollback().await?;

    let resumed = fixture.claim(available_at_ms).await?;
    next(fixture.dispatch(&resumed, available_at_ms).await?);
    let children = fixture.children().await?;
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].1, KEY);
    Ok(())
}

#[tokio::test]
async fn rejected_generation_still_advances_after_a_reclaim_by_the_same_worker()
-> Result<(), DispatchError> {
    let fixture = Fixture::new(send()).await?;
    fixture.seed_binding().await?;
    let now = SystemClock::now_ms();
    let expired = fixture.claim(now).await?;
    // Eligibility uses PostgreSQL's clock, not the claimant's timestamp.
    sqlx::query(
        "UPDATE factory_deferred_decisions SET lease_expires_at = clock_timestamp()
         WHERE id = $1::uuid AND status = 'leased' AND lease_owner = $2",
    )
    .bind(ID)
    .bind(&expired.lease_owner)
    .execute(fixture.pool())
    .await?;
    let reclaim_at = SystemClock::now_ms();
    let reclaimed = fixture.claim(reclaim_at).await?;
    assert_ne!(expired.lease_owner, reclaimed.lease_owner);
    let stale = fixture.dispatch(&expired, reclaim_at).await.unwrap_err();
    assert!(
        stale.to_string().contains(&format!("missed the live lease for decision {ID}")),
        "unexpected stale dispatch failure: {stale}"
    );
    assert_eq!(fixture.state().await?, ("leased".into(), 0, 2));
    assert!(fixture.children().await?.is_empty());

    sqlx::query("UPDATE factory_run_bindings SET stop_requested_at = now() WHERE id = $1::uuid")
        .bind(BINDING)
        .execute(fixture.pool())
        .await?;
    let outcome = fixture.dispatch(&reclaimed, reclaim_at).await?;
    let Outcome::Settled(Settled::Failed(failure)) = outcome else {
        return Err(format!("expected a known rejection, got {outcome:?}").into());
    };
    assert!(!failure.terminal);
    assert_eq!(
        failure.last_error,
        "sendMessage requires exactly one active Factory run binding"
    );
    assert_eq!(fixture.state().await?, ("retry".into(), 1, 2));
    assert!(fixture.children().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn authoring_and_route_again_lanes_claim_nothing_while_paused() -> Result<(), DispatchError> {
    use super::super::factory_intake_route_again_queue as queue;
    use scarlett_core::contracts::factory_dispatch_cycle::MaintenanceLane;
    use scarlett_runtime::dispatcher::serve::MaintenanceHandler;

    const COMMENT: &str = "gitlab:octo/repo:1:address-merge-request-comment";
    const GONE: &str = "a1000000-0000-4000-8000-0000000000ff";
    let mut fixture = Fixture::new(json!({
        "type":"sendMessage", "role":"work", "message":"address it", "priority":"high",
        "idempotencyKey":COMMENT
    }))
    .await?;
    sqlx::query("UPDATE factory_deferred_decisions SET idempotency_key=$1, actor=$2")
        .bind(COMMENT)
        .bind(json!({"type":"gitlab","username":"alice","trusted":true,"factoryAuthored":false}))
        .execute(fixture.pool())
        .await?;
    queue::enqueue(
        &mut *fixture.pool().acquire().await?,
        GONE,
        ID,
        &json!({
            "type":"upsertLinkedWorkItem", "idempotencyKey":"paused-route", "board":"work",
            "source":"github-issue", "sourceKey":"paused:route:issue:2", "title":"Paused route",
            "url":null, "stage":"intake", "metadata":{"labels":[],"author":"local-fixture"}
        }),
    )
    .await?;
    let pause_dir = tempfile::tempdir()?;
    let pause_file = pause_dir.path().join("pause");
    std::fs::write(&pause_file, b"")?;
    fixture.effects.storage.dispatch_pause =
        scarlett_runtime::dispatcher::pause::DispatchPause::at(pause_file.clone());
    let maintenance = Maintenance::new(fixture.effects.clone());

    let outcome = fixture.effects.poll_authoring().await?;
    assert!(matches!(outcome, PumpOutcome::Idle(None)));
    assert_eq!(maintenance.step(MaintenanceLane::RouteAgain).await?, 0);
    let claims = "SELECT array_agg(claim_generation ORDER BY idempotency_key)
                  FROM factory_deferred_decisions WHERE status='pending'";
    let held: Vec<i64> = sqlx::query_scalar(claims).fetch_one(fixture.pool()).await?;
    assert_eq!(held, [0, 0], "a paused lane claimed a decision");

    std::fs::remove_file(&pause_file)?;
    let outcome = fixture.effects.poll_authoring().await?;
    assert!(matches!(outcome, PumpOutcome::Settled));
    assert_eq!(maintenance.step(MaintenanceLane::RouteAgain).await?, 1);
    Ok(())
}
