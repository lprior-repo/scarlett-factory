use std::error::Error;

use serde::Deserialize;

use scarlett_runtime::{
    funding_policy::{FundedRun, FundingPolicy},
    pg::{
        factory_attempt_archive::{
            AttemptRetirement, ExhaustionReason, MovedParentBoundary, RetirementOutcome,
            retire_moved_parent_attempt,
        },
        work_item_funding::{
            AttemptIdentity, reserve_initial_attempt, reserve_next_call, set_work_item_limit,
            settle_call,
        },
    },
    run_start::lineage::{PendingAttemptIdentity, bind_initial_attempt},
};
use sqlx::{PgPool, Postgres, Transaction};

#[allow(dead_code)]
#[path = "support/factory_schema.rs"]
mod factory_schema;

type TestResult = Result<(), Box<dyn Error>>;
const ORG: &str = "org-archive";
const PROJECT: &str = "project-archive";
const ITEM: &str = "item-archive";
const OWNER: &str = "lease-owner";
const SCOPE: &str = "billing-main";
const TURN: &str = "kickoff:item-archive";
const RUN: FundedRun<'static> = FundedRun {
    logical_turn_id: TURN,
    org_id: ORG,
    project_id: PROJECT,
    work_item_id: ITEM,
};
const OLD_PARENT: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const MOVED_PARENT: &str = "da39a3ee5e6b4b0d3255bfef95601890afd80709";
const RETRY_DELAY_MS: i64 = 250;

fn uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn policy(generation_cap: u32, reservation_microusd: u64) -> FundingPolicy {
    policy_for_item(ITEM, generation_cap, reservation_microusd)
}

fn policy_for_item(
    work_item_id: &str,
    generation_cap: u32,
    reservation_microusd: u64,
) -> FundingPolicy {
    FundingPolicy::from_json(
        format!(
            r#"{{"entries":[{{"logicalTurnId":"{TURN}","providerFundingScope":"{SCOPE}","provider":"provider","model":"model","credentialScope":"user","orgId":"{ORG}","projectId":"{PROJECT}","workItemId":"{work_item_id}","limitMicrousd":200,"perCallMaxMicrousd":{},"retryPolicy":{{"generationCap":{generation_cap},"reservationMicrousd":{reservation_microusd},"retryDelayMs":{RETRY_DELAY_MS}}}}}]}}"#,
            reservation_microusd.min(100)
        )
        .as_bytes(),
    )
    .expect("static test policy is valid")
}

fn identity_for_item_at_parent(
    pending_start_id: &str,
    work_item_id: &str,
    parent: &str,
) -> AttemptIdentity {
    AttemptIdentity {
        pending_start_id: pending_start_id.to_owned(),
        org_id: ORG.to_owned(),
        factory_project_id: PROJECT.to_owned(),
        work_item_id: work_item_id.to_owned(),
        work_item_generation: 1,
        attempt_ordinal: 1,
        parent: Some(parent.to_owned()),
        lease_owner: OWNER.to_owned(),
        claim_generation: 7,
    }
}

fn retirement(
    identity: AttemptIdentity,
    observed_parent: String,
    now_ms: i64,
) -> AttemptRetirement {
    let branch = format!("workers/{}", identity.work_item_id);
    AttemptRetirement {
        identity,
        observed_parent,
        provider_funding_scope: SCOPE.to_owned(),
        logical_turn_id: TURN.to_owned(),
        effect_history: serde_json::json!({
            "candidateTree": "tree-1",
            "artifactId": "artifact-1",
            "branch": branch
        }),
        boundary: MovedParentBoundary::Seal,
        now_ms,
    }
}

async fn schema_setup(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(
        "CREATE TABLE factory_run_bindings (
            id uuid PRIMARY KEY, org_id text NOT NULL,
            factory_project_id text NOT NULL, work_item_id text NOT NULL,
            role text NOT NULL, thread_id text NOT NULL, resource_id text NOT NULL,
            session_id text NOT NULL, branch text NOT NULL, status text NOT NULL,
            created_at timestamptz NOT NULL);",
    )
    .execute(pool)
    .await?;
    let mut tx = pool.begin().await?;
    scarlett_runtime::pg::work_item_funding::ensure_schema_in(&mut tx).await?;
    scarlett_runtime::run_start::lineage::ensure_schema_in(&mut tx).await?;
    scarlett_runtime::pg::factory_attempt_archive::ensure_schema_in(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn setup_attempt(
    pool: &PgPool,
    pending_id: &str,
    limit: i64,
    initial_grant: i64,
) -> Result<AttemptIdentity, Box<dyn Error>> {
    setup_attempt_for_item(
        pool,
        pending_id,
        ITEM,
        "00000000-0000-4000-8000-000000000999",
        OLD_PARENT,
        limit,
        initial_grant,
    )
    .await
}

async fn setup_attempt_for_item(
    pool: &PgPool,
    pending_id: &str,
    work_item_id: &str,
    binding_id: &str,
    initial_parent: &str,
    limit: i64,
    initial_grant: i64,
) -> Result<AttemptIdentity, Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO factory_run_bindings
         (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
          session_id, branch, status, created_at)
         VALUES ($1::uuid, $2, $3, $4, 'worker', 'thread', 'resource', 'session', 'main', 'active', now())",
    )
    .bind(binding_id)
    .bind(ORG)
    .bind(PROJECT)
    .bind(work_item_id)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts
         (id, org_id, factory_project_id, binding_id, kickoff_key, message,
          status, attempts, claim_generation, available_at, lease_owner, lease_expires_at,
          work_item_generation, created_at, updated_at)
         VALUES ($1::uuid, $2, $3, $4, 'kickoff', 'message',
                 'leased', 1, 7, now(), $5, now() + interval '10 minutes', 1, now(), now())",
    )
    .bind(pending_id)
    .bind(ORG)
    .bind(PROJECT)
    .bind(binding_id)
    .bind(OWNER)
    .execute(pool)
    .await?;
    set_work_item_limit(pool, ORG, PROJECT, work_item_id, limit).await?;
    let identity = identity_for_item_at_parent(pending_id, work_item_id, initial_parent);
    let mut tx = pool.begin().await?;
    let bound = bind_initial_attempt(
        &mut *tx,
        &PendingAttemptIdentity {
            pending_start_id: pending_id.to_owned(),
            org_id: ORG.to_owned(),
            factory_project_id: PROJECT.to_owned(),
            work_item_id: work_item_id.to_owned(),
            lease_owner: OWNER.to_owned(),
            claim_generation: 7,
        },
        initial_parent,
        1,
    )
    .await?;
    if !bound {
        return Err("initial attempt lineage was not bound".into());
    }
    tx.commit().await?;
    reserve_initial_attempt(pool, &identity, initial_grant).await?;
    Ok(identity)
}

async fn retire(
    pool: &PgPool,
    identity: AttemptIdentity,
    authorization: &scarlett_runtime::funding_policy::FundingAuthorization,
    now_ms: i64,
) -> Result<RetirementOutcome, Box<dyn Error>> {
    let mut tx = pool.begin().await?;
    let result = retire_moved_parent_attempt(
        &mut tx,
        retirement(identity, MOVED_PARENT.to_owned(), now_ms),
        authorization,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

async fn archive_row(
    tx: &mut Transaction<'_, Postgres>,
    pending_id: &str,
) -> Result<(String, Option<String>, serde_json::Value), sqlx::Error> {
    sqlx::query_as(
        "SELECT outcome, terminal_reason, effect_history FROM factory_work_item_attempt_archive
         WHERE pending_start_id = $1::uuid AND work_item_generation = 1 AND attempt_ordinal = 1",
    )
    .bind(pending_id)
    .fetch_one(&mut **tx)
    .await
}

async fn replay_accepted_update(
    pool: &PgPool,
    identity: &AttemptIdentity,
    event: &ThreeTraceEvent,
    call_cost_microusd: i64,
) -> Result<(), Box<dyn Error>> {
    if event.action != "accepted-update"
        || identity.work_item_generation != event.generation
        || identity.parent.as_deref() != Some(event.pinned_parent.as_str())
    {
        return Err("accepted trace event does not match its persisted input lineage".into());
    }
    let actual = event
        .spent_microusd
        .ok_or("accepted event has no recorded charge")?;
    let ticket = reserve_next_call(
        pool,
        identity,
        call_cost_microusd,
        "provider",
        "model",
        SCOPE,
    )
    .await?;
    settle_call(pool, &ticket.ticket_id, actual).await?;
    scarlett_runtime::pg::work_item_funding::release_retry(pool, identity).await?;
    let completed = sqlx::query(
        "UPDATE factory_pending_starts SET status = 'completed', lease_owner = NULL,
                lease_expires_at = NULL, updated_at = now()
         WHERE id = $1::uuid AND status = 'leased' AND lease_owner = $2 AND claim_generation = $3",
    )
    .bind(&identity.pending_start_id)
    .bind(&identity.lease_owner)
    .bind(identity.claim_generation)
    .execute(pool)
    .await?
    .rows_affected();
    if completed != 1 {
        return Err("accepted trace competitor did not complete its persisted lease".into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct ThreeTrace {
    input_kind: String,
    source_log: String,
    specification: String,
    scenario: String,
    variant: String,
    generation_cap: i64,
    work_item_budget_microusd: i64,
    attempt_reservation_microusd: i64,
    call_cost_microusd: i64,
    events: Vec<ThreeTraceEvent>,
    competitors: Vec<String>,
}

#[derive(Clone, Deserialize)]
struct ThreeTraceEvent {
    competitor: String,
    action: String,
    boundary: Option<String>,
    generation: i64,
    pinned_parent: String,
    new_parent: Option<String>,
    observed_parent: Option<String>,
    spent_microusd: Option<i64>,
    outcome: Option<String>,
    successor_generation: Option<i64>,
    successor_parent: Option<String>,
    terminal_reason: Option<String>,
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and a disposable loopback PostgreSQL database"]
async fn moved_parent_archives_and_queues_only_a_funded_successor() -> TestResult {
    factory_schema::with_factory_pool("attemptarchive", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_attempt(&pool, &uuid(801), 200, 100).await?;
        let authorization = policy(3, 100).authorize(RUN, SCOPE)?;
        let outcome = retire(&pool, identity.clone(), &authorization, 10_000).await?;
        let RetirementOutcome::Queued { successor, available_at_ms } = outcome else {
            return Err("funded moved parent was not queued".into());
        };
        assert_eq!(successor.work_item_generation, 2);
        assert_eq!(successor.attempt_ordinal, 2);
        assert_eq!(successor.parent.as_deref(), Some(MOVED_PARENT));
        assert_eq!(available_at_ms, 10_250);
        let pending: (String, String, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT status, work_item_generation::text, lease_owner, observed_parent
             FROM factory_pending_starts WHERE id = $1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(pending, ("retry".into(), "2".into(), None, Some(MOVED_PARENT.into())));
        let attempt_lineage: (i64, String, i64) = sqlx::query_as(
            "SELECT work_item_generation, observed_parent, attempt_ordinal
             FROM factory_pending_starts WHERE id = $1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(attempt_lineage, (2, MOVED_PARENT.into(), 2));
        let mut tx = pool.begin().await?;
        let archived = archive_row(&mut tx, &identity.pending_start_id).await?;
        assert_eq!(archived.0, "retrying");
        assert_eq!(archived.1, None);
        assert_eq!(archived.2["artifactId"], "artifact-1");
        let reservations: (String, i64, String) = sqlx::query_as(
            "SELECT status, granted_microusd, lease_owner FROM factory_work_item_funding_reservations
             WHERE pending_start_id = $1::uuid AND work_item_generation = 2 AND attempt_ordinal = 2",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(reservations, ("reserved".into(), 100, OWNER.into()));
        tx.rollback().await?;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and a disposable loopback PostgreSQL database"]
async fn unresolved_provider_usage_prevents_archive_and_keeps_attempt_leased() -> TestResult {
    factory_schema::with_factory_pool("archiveunresolved", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_attempt(&pool, &uuid(804), 200, 100).await?;
        reserve_next_call(&pool, &identity, 20, "provider", "model", SCOPE).await?;
        let authorization = policy(3, 100).authorize(RUN, SCOPE)?;
        let mut tx = pool.begin().await?;
        let result = retire_moved_parent_attempt(
            &mut tx,
            retirement(identity.clone(), MOVED_PARENT.to_owned(), 40_000),
            &authorization,
        ).await;
        assert!(matches!(result, Err(scarlett_runtime::pg::factory_attempt_archive::AttemptArchiveError::Funding(
            scarlett_runtime::pg::work_item_funding::FundingError::UnresolvedCalls
        ))));
        tx.rollback().await?;
        let state: (String, i64, i64) = sqlx::query_as(
            "SELECT p.status, (SELECT count(*) FROM factory_work_item_attempt_archive a WHERE a.pending_start_id = p.id),
                    (SELECT remaining_microusd FROM factory_work_item_funding_reservations r
                     WHERE r.pending_start_id = p.id AND r.work_item_generation = 1 AND r.attempt_ordinal = 1)
             FROM factory_pending_starts p WHERE p.id = $1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(state, ("leased".into(), 0, 80));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and a disposable loopback PostgreSQL database"]
async fn unchanged_parent_does_not_retire_or_archive_the_attempt() -> TestResult {
    factory_schema::with_factory_pool("archiveunchanged", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_attempt(&pool, &uuid(805), 200, 100).await?;
        let authorization = policy(3, 100).authorize(RUN, SCOPE)?;
        let input = retirement(identity.clone(), OLD_PARENT.to_owned(), 50_000);
        let mut tx = pool.begin().await?;
        let outcome = retire_moved_parent_attempt(&mut tx, input, &authorization).await?;
        assert_eq!(outcome, RetirementOutcome::Stale);
        tx.commit().await?;
        let state: (String, i64, String, i64) = sqlx::query_as(
            "SELECT p.status, (SELECT count(*) FROM factory_work_item_attempt_archive a WHERE a.pending_start_id = p.id),
                    r.status, r.remaining_microusd
             FROM factory_pending_starts p
             JOIN factory_work_item_funding_reservations r
               ON r.pending_start_id = p.id AND r.work_item_generation = 1 AND r.attempt_ordinal = 1
             WHERE p.id = $1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(state, ("leased".into(), 0, "reserved".into(), 100));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and a disposable loopback PostgreSQL database"]
async fn generation_cap_archives_a_terminal_reason_without_queueing() -> TestResult {
    factory_schema::with_factory_pool("archivegeneration", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_attempt(&pool, &uuid(802), 200, 100).await?;
        let authorization = policy(1, 100).authorize(RUN, SCOPE)?;
        let outcome = retire(&pool, identity.clone(), &authorization, 20_000).await?;
        assert_eq!(
            outcome,
            RetirementOutcome::Exhausted {
                reason: ExhaustionReason::GenerationExhausted
            }
        );
        let row: (String, Option<String>) = sqlx::query_as(
            "SELECT outcome, terminal_reason FROM factory_work_item_attempt_archive
             WHERE pending_start_id = $1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            row,
            (
                "exhausted-generation".into(),
                Some("generation-exhausted".into())
            )
        );
        let pending: (String, Option<String>) = sqlx::query_as(
            "SELECT status, lease_owner FROM factory_pending_starts WHERE id = $1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(pending, ("failed".into(), None));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and a disposable loopback PostgreSQL database"]
async fn a_successor_the_project_limit_does_not_cover_ends_as_exhausted() -> TestResult {
    let policy = FundingPolicy::from_json(
        serde_json::json!({"entries": [{
            "providerFundingScope": SCOPE, "provider": "provider", "model": "model",
            "credentialScope": "user", "orgId": ORG, "projectId": PROJECT,
            "limitMicrousd": 200, "projectLimitMicrousd": 249, "perCallMaxMicrousd": 100,
            "retryPolicy": {"generationCap": 3, "reservationMicrousd": 100, "retryDelayMs": 0}
        }]})
        .to_string()
        .as_bytes(),
    )?;
    let authorization = policy.authorize(RUN, SCOPE)?;
    factory_schema::with_factory_pool("archiveproject", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_attempt(&pool, &uuid(805), 200, 100).await?;
        setup_attempt_for_item(
            &pool,
            &uuid(806),
            "item-other",
            &uuid(998),
            OLD_PARENT,
            200,
            150,
        )
        .await?;
        let outcome = retire(&pool, identity, &authorization, 30_000).await?;
        assert_eq!(
            outcome,
            RetirementOutcome::Exhausted {
                reason: ExhaustionReason::BudgetExhausted
            }
        );
        let held: Vec<(String, i64)> = sqlx::query_as(
            "SELECT work_item_id, reserved_microusd FROM factory_work_item_funding \
             ORDER BY work_item_id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(held, [(ITEM.to_owned(), 0), ("item-other".to_owned(), 150)]);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and a disposable loopback PostgreSQL database"]
async fn insufficient_successor_budget_rolls_back_lineage_before_terminal_archive() -> TestResult {
    factory_schema::with_factory_pool("archivebudget", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_attempt(&pool, &uuid(803), 80, 80).await?;
        let ticket = reserve_next_call(&pool, &identity, 40, "provider", "model", SCOPE).await?;
        settle_call(&pool, &ticket.ticket_id, 30).await?;
        let authorization = policy(3, 100).authorize(RUN, SCOPE)?;
        let outcome = retire(&pool, identity.clone(), &authorization, 30_000).await?;
        assert_eq!(outcome, RetirementOutcome::Exhausted { reason: ExhaustionReason::BudgetExhausted });
        let ledger: (i64, i64) = sqlx::query_as(
            "SELECT reserved_microusd, spent_microusd FROM factory_work_item_funding
             WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(ITEM)
        .fetch_one(&pool)
        .await?;
        assert_eq!(ledger, (0, 30));
        let reservation_status: String = sqlx::query_scalar(
            "SELECT status FROM factory_work_item_funding_reservations
             WHERE pending_start_id = $1::uuid AND work_item_generation = 1 AND attempt_ordinal = 1",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(reservation_status, "released");
        let row: (String, Option<String>) = sqlx::query_as(
            "SELECT outcome, terminal_reason FROM factory_work_item_attempt_archive
             WHERE pending_start_id = $1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row, ("exhausted-budget".into(), Some("budget-exhausted".into())));
        let lineage: (String, i64, String, i64) = sqlx::query_as(
            "SELECT status, work_item_generation, observed_parent, attempt_ordinal
             FROM factory_pending_starts WHERE id = $1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(lineage, ("failed".into(), 1, OLD_PARENT.into(), 1));
        Ok(())
    })
    .await
}
