use std::cell::Cell;

use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_core::contracts::factory_dispatch_settle::Settled;
use scarlett_runtime::pg::factory_dispatch_leases::{DecisionClaim, claim_supported_decisions};
use scarlett_runtime::pg::factory_dispatch_settle::Outcome;
use serde_json::json;

use super::super::decision_kickoff::LOSE_REGISTRATION_REPLY;
use super::super::agent_controller::test_support::storage_at;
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
        INSERT INTO projects (id, org_id, created_by, name, default_model_id, created_at, updated_at)
        VALUES ($1::uuid, 'local', 'local', 'Registration test', 'fixture-model', now(), now())
        RETURNING id
    ), work AS (
        INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
        SELECT $2::uuid, 'local', id::text, 'Registration test work', now(), now() FROM project
        RETURNING id, factory_project_id
    ), card AS (
        INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id,
            board, stages, stage_history, sessions, metadata, created_by, created_at, updated_at)
        SELECT id, 'local', factory_project_id, id::text, 'work', '[]', '[]', '{}', '{\"flowItem\":\"feature\",\"planType\":\"planned\"}', 'local', now(), now() FROM work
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
        claim_supported_decisions(self.pool(), claim, Some("local"))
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

#[tokio::test]
async fn rust_build_refuses_missing_or_superseded_clause_contract() -> Result<(), DispatchError> {
    for (state, clause, version) in [(None, 1, 1), (Some("superseded"), 1, 1), (Some("accepted"), 2, 1), (Some("accepted"), 1, 2)] {
        let fixture = Fixture::new(json!({
            "type": "invokeSkill", "role": "work", "skillName": "factory-build"
        })).await?;
        set_rust_bead(fixture.pool()).await?;
        if let Some(state) = state {
            seed_rust_contract(fixture.pool(), state).await?;
        }
        sqlx::query("UPDATE factory_board_items SET metadata=metadata || $2 WHERE id=$1::uuid")
            .bind(ITEM).bind(json!({"clause":clause,"contractVersion":version})).execute(fixture.pool()).await?;
        let now = SystemClock::now_ms();
        let row = fixture.claim(now).await?;
        let Outcome::Settled(Settled::Failed(refusal)) = fixture.dispatch(&row, now).await? else {
            return Err("Rust build without an accepted contract was admitted".into());
        };
        assert!(refusal.last_error.contains("contract"), "{refusal:?}");
        assert!(fixture.children().await?.is_empty());
        let bound: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_run_bindings
            WHERE org_id='local' AND factory_project_id=$1 AND work_item_id=$2 AND status='active')")
            .bind(PROJECT).bind(ITEM).fetch_one(fixture.pool()).await?;
        assert!(!bound, "refused contract left an active binding");
    }
    Ok(())
}

async fn set_rust_bead(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE factory_board_items SET metadata=$1 WHERE org_id='local' AND factory_project_id=$2 AND id=$3::uuid")
        .bind(json!({"language":"rust","clause":1,"hypothesis":"change improves reliability","flowItem":"feature","startTier":"cheap","contractVersion":1,"planType":"planned"}))
        .bind(PROJECT).bind(ITEM).execute(pool).await?;
    Ok(())
}

async fn seed_rust_contract(pool: &PgPool, state: &str) -> Result<Value, sqlx::Error> {
    let clauses = json!([{"number":1,"requirement":"Adds two numbers","kind":{"type":"behavior"}}]);
    let draft = json!({"contract":{"version":1,"state":"draft","clauses":clauses},
        "types":"struct Pair;","invariants":"Sum uses both operands","acceptance_test":"#[test] fn spec_001_example_adds_pair() {} #[test] fn spec_001_property_adds_pair() {}"});
    sqlx::query("WITH contract AS (INSERT INTO factory_clause_contracts
        (org_id,factory_project_id,work_item_id,version,state,clauses)
        VALUES ('local',$1,$2,1,$3,$4))
        INSERT INTO factory_contract_submissions (org_id,factory_project_id,work_item_id,version,
            author_run_id,author_id,draft,expected_version,decision,reviewer_id)
        VALUES ('local',$1,$2,1,'plan','author',$5,0,'approved','reviewer')")
        .bind(PROJECT).bind(ITEM).bind(state).bind(&clauses).bind(&draft).execute(pool).await?;
    Ok(draft)
}

#[tokio::test]
async fn legacy_unmarked_decision_without_classification_cannot_start() -> Result<(), DispatchError> {
    let fixture = Fixture::new(json!({"type":"invokeSkill","role":"work","skillName":"registration-fixture"})).await?;
    sqlx::query("UPDATE factory_board_items SET metadata='{}' WHERE id=$1::uuid AND org_id='local' AND factory_project_id=$2")
        .bind(ITEM).bind(PROJECT).execute(fixture.pool()).await?;
    fixture.seed_binding().await?;
    let now = SystemClock::now_ms();
    let row = fixture.claim(now).await?;
    let Outcome::Settled(Settled::Failed(refusal)) = fixture.dispatch(&row, now).await? else {
        return Err("unclassified legacy decision was admitted through an existing session".into());
    };
    assert!(refusal.last_error.contains("classifications"), "{refusal:?}");
    assert!(fixture.children().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn approved_build_without_a_repository_never_registers_a_kickoff() -> Result<(), DispatchError>
{
    let fixture = Fixture::new(json!({
        "type": "invokeSkill", "role": "work", "skillName": "factory-build"
    }))
    .await?;
    let now = SystemClock::now_ms();
    let row = fixture.claim(now).await?;
    let Outcome::Settled(Settled::Failed(refusal)) = fixture.dispatch(&row, now).await? else {
        return Err("build without a repository did not fail at admission".into());
    };
    assert!(refusal.terminal, "{refusal:?}");
    assert!(
        refusal.last_error.contains("without repository setup"),
        "{refusal:?}"
    );
    assert!(fixture.children().await?.is_empty());
    let bindings: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_run_bindings")
        .fetch_one(fixture.pool())
        .await?;
    assert_eq!(bindings, 0);
    Ok(())
}

#[tokio::test]
async fn queued_build_without_repository_setup_settles_and_allows_a_new_start()
-> Result<(), DispatchError> {
    use scarlett_runtime::pg::factory_dispatch_leases::claim_pending_starts;
    const CHILD: &str = "SCARLETT_QUEUED_BUILD_RETRY_CHILD";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir()?;
        let name = std::thread::current()
            .name()
            .ok_or("test harness thread is unnamed")?
            .to_owned();
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(240),
            tokio::process::Command::new(std::env::current_exe()?)
                .args(["--exact", &name, "--nocapture"])
                .env(CHILD, root.path())
                .env("SCARLETT_LOCAL_REPOSITORY_MAP", root.path().join("mapping"))
                .env("SCARLETT_SANDBOX_WORKTREE", root.path())
                .env("SCARLETT_SANDBOX_TEMP", root.path())
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return Ok(());
    };
    let fixture = Fixture::new(json!({
        "type": "invokeSkill", "role": "work", "skillName": "factory-build"
    }))
    .await?;
    let pool = fixture.pool();
    set_rust_bead(pool).await?;
    let draft = seed_rust_contract(pool, "accepted").await?;
    let link: String = sqlx::query_scalar(
        "WITH installation AS (
             INSERT INTO source_control_installations (id, integration_id, org_id,
                 connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at)
             VALUES (gen_random_uuid(), 'github', 'local', 'local', 'build-retry',
                 'Build retry fixture', 'Organization', '{}', now()) RETURNING id
         ), repository AS (
             INSERT INTO source_control_repositories (id, installation_id, external_id,
                 slug, default_branch, provider_metadata, created_at, updated_at)
             SELECT gen_random_uuid(), id::text, 'build-retry', 'fixture/build-retry',
                 'main', '{}', now(), now() FROM installation RETURNING id
         ), connection AS (
             INSERT INTO factory_project_source_control_connections (id, factory_project_id,
                 integration_id, installation_id, created_by_user_id, created_at)
             SELECT gen_random_uuid(), $1::uuid, 'github', id::text, 'local', now()
             FROM installation RETURNING id
         )
         INSERT INTO factory_project_repositories (id, connection_id, repository_id,
             branch, position, in_environment, last_build_status, created_at, updated_at)
         SELECT gen_random_uuid(), connection.id::text, repository.id::text,
             'main', 1, true, 'configured', now(), now() FROM connection CROSS JOIN repository
         RETURNING id::text",
    ).bind(PROJECT).fetch_one(pool).await?;
    let root = std::path::PathBuf::from(root);
    let path = root.join("mapping");
    let mapping = serde_json::to_vec(&json!([{
        "org_id": "local", "factory_project_id": PROJECT, "project_repository_id": link,
        "mirror_path": root, "revision": "1111111111111111111111111111111111111111"
    }]))?;
    std::fs::write(&path, &mapping)?;
    let now = SystemClock::now_ms() + 100;
    let row = fixture.claim(now).await?;
    let outcome = fixture.dispatch(&row, now).await?;
    assert!(
        matches!(outcome, Outcome::Settled(Settled::Postponed { .. })),
        "{outcome:?}"
    );
    let first = fixture
        .children()
        .await?
        .pop()
        .ok_or("build did not queue kickoff")?;
    let locked: Value = sqlx::query_scalar("SELECT locked_contract FROM factory_run_bindings WHERE id::text=$1")
        .bind(&first.2).fetch_one(pool).await?;
    assert_eq!(locked["version"], 1);
    assert_eq!(locked["clause"], 1);
    assert_eq!(locked["hypothesis"], "change improves reliability");
    assert_eq!(locked["draft"], draft);
    std::fs::remove_file(&path)?;
    let now = SystemClock::now_ms() + 1_000;
    let leased = claim_pending_starts(
        pool,
        LeaseClaim {
            owner_id: OWNER,
            now_ms: now,
            lease_expires_at_ms: now + LEASE_MS,
            limit: 1,
        },
    )
    .await?
    .pop()
    .ok_or("kickoff not claimed")?;
    let record = PendingStart {
        id: leased.id,
        org_id: leased.org_id,
        factory_project_id: leased.factory_project_id,
        binding_id: leased.binding_id,
        kickoff_key: leased.kickoff_key,
        message: leased.message,
        attempts: leased.attempts.into(),
    };
    let owner = leased.lease_owner.ok_or("kickoff lease missing")?;
    let result = fixture
        .effects
        .run_pending(record, &owner)
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert!(matches!(result, PendingStartDisposition::Settled));
    let (status, attempts, reason, opened): (String, i32, String, bool) = sqlx::query_as(
        "SELECT status, attempts, last_error, EXISTS (SELECT 1 FROM factory_open_runs)
         FROM factory_pending_starts WHERE kickoff_key=$1",
    )
    .bind(KEY)
    .fetch_one(pool)
    .await?;
    assert_eq!((status.as_str(), attempts, opened), ("failed", 1, false));
    assert!(reason.contains("without repository setup"), "{reason}");
    let status: String =
        sqlx::query_scalar("SELECT status FROM factory_run_bindings WHERE id=$1::uuid")
            .bind(&first.2)
            .fetch_one(pool)
            .await?;
    assert_eq!(status, "active");

    std::fs::write(path, mapping)?;
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id,
             work_item_id, evaluation_id, idempotency_key, causal_chain, decision, status,
             attempts, available_at, approved_at, created_at, updated_at)
         SELECT gen_random_uuid(), org_id, factory_project_id, work_item_id, 'build-retry',
             'build-retry', causal_chain, decision, 'pending', 0,
             clock_timestamp(), now(), now(), now()
         FROM factory_deferred_decisions WHERE id=$1::uuid",
    )
    .bind(ID)
    .execute(pool)
    .await?;
    // The first decision was only postponed; on a slow host it is due again.
    sqlx::query("UPDATE factory_deferred_decisions SET available_at = now() + interval '1 hour' WHERE id = $1::uuid")
        .bind(ID).execute(pool).await?;
    let now = SystemClock::now_ms() + 100;
    let row = fixture.claim(now).await?;
    let outcome = fixture.dispatch(&row, now).await?;
    assert_ne!(row.id, ID);
    assert!(
        matches!(outcome, Outcome::Settled(Settled::Postponed { .. })),
        "{outcome:?}"
    );
    let (replacement, resumed_session, prior_session, kickoff_status): (
        String,
        String,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT b.id::text, b.session_id, old.session_id, p.status
             FROM factory_run_bindings b
             JOIN factory_pending_starts p ON p.binding_id=b.id::text AND p.kickoff_key<>$2
             JOIN factory_run_bindings old ON old.id=$1::uuid
             JOIN factory_board_items c ON c.id::text=b.work_item_id
                 AND c.sessions->'work'->>'sessionId'=b.session_id
             WHERE b.org_id='local' AND b.factory_project_id=$3 AND b.work_item_id=$4
                 AND b.role='work' AND b.status='active' AND old.status='revoked'",
    )
    .bind(first.2.as_str())
    .bind(KEY)
    .bind(PROJECT)
    .bind(ITEM)
    .fetch_one(pool)
    .await?;
    assert_ne!(replacement, first.2);
    assert_eq!(resumed_session, prior_session);
    assert_eq!(kickoff_status, "pending");
    Ok(())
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
    let exhausted = "Factory provider run exhausted its retries";
    // Other text can quote a provider, so only the known reason is passed on.
    for (code, child, shown) in [
        ("run_failed", None, exhausted),
        ("run_failed", Some("provider text"), exhausted),
        ("run_failed", Some(UNANSWERED_REQUEST), UNANSWERED_REQUEST),
        (
            "run_failed",
            Some("The run was stopped."),
            "The run was stopped.",
        ),
        (
            "run_allowance_spent",
            Some("provider text"),
            "Agent used up its model allowance before finishing",
        ),
    ] {
        failed_child_fails_decision(code, child, shown).await?;
    }
    Ok(())
}

async fn failed_child_fails_decision(
    code: &str,
    child_error: Option<&str>,
    shown: &str,
) -> Result<(), DispatchError> {
    let fixture = Fixture::new(invoke()).await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts
         (id, org_id, factory_project_id, binding_id, kickoff_key, message, status,
          attempts, available_at, created_at, updated_at, last_error, failure_code)
         VALUES (gen_random_uuid(), 'local', $1, $2, $3, 'Test instructions.', 'failed',
                 1, now(), now(), now(), $4, $5)",
    )
    .bind(PROJECT)
    .bind(BINDING)
    .bind(KEY)
    .bind(child_error)
    .bind(code)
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
    assert_eq!(failure.code.as_str(), code);
    assert_eq!(failure.last_error, shown);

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
            Some(code.into()),
            Some(shown.into()),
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
        stale
            .to_string()
            .contains(&format!("missed the live lease for decision {ID}")),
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
    use super::super::intake_route_again_queue as queue;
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
