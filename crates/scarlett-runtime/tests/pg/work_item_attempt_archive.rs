use std::error::Error;

use serde::Deserialize;

use scarlett_runtime::{
    funding_policy::FundingPolicy,
    pg::{
        factory_attempt_archive::{
            AttemptRetirement, ExhaustionReason, MovedParentBoundary, RetirementOutcome,
            retire_moved_parent_attempt,
        },
        work_item_funding::{
            AttemptIdentity, reserve_initial_attempt, reserve_next_call,
            set_work_item_limit, settle_call,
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
const OLD_PARENT: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const MOVED_PARENT: &str = "da39a3ee5e6b4b0d3255bfef95601890afd80709";
const RETRY_DELAY_MS: i64 = 250;

fn uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn policy(generation_cap: u32, reservation_microusd: u64) -> FundingPolicy {
    policy_for_item(ITEM, generation_cap, reservation_microusd)
}

fn policy_for_item(work_item_id: &str, generation_cap: u32, reservation_microusd: u64) -> FundingPolicy {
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

fn retirement(identity: AttemptIdentity, observed_parent: String, now_ms: i64) -> AttemptRetirement {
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
    let ticket = reserve_next_call(pool, identity, call_cost_microusd, "provider", "model", SCOPE).await?;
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
async fn replays_two_competitor_constructed_model_case_against_postgres_archive_adapter() -> TestResult {
    let trace: ThreeTrace = serde_json::from_str(include_str!("fixtures/two_competitor_archive.json"))?;
    assert_eq!(trace.input_kind, "constructed-input-not-extracted-tlc-trace");
    assert_eq!(trace.specification, "ThreeSpec");
    assert_eq!(trace.scenario, "Parallel");
    assert_eq!(trace.variant, "normal");
    assert_eq!(trace.generation_cap, 2);
    assert_eq!(trace.work_item_budget_microusd, 4);
    assert_eq!(trace.attempt_reservation_microusd, 2);
    assert_eq!(trace.call_cost_microusd, 1);
    assert_eq!(
        trace.competitors.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["worker-1", "worker-2"]
    );
    assert_eq!(trace.events.len(), 3);
    let first_update = trace.events[0].clone();
    let moved = trace.events[1].clone();
    let retry_update = trace.events[2].clone();
    assert_eq!(first_update.competitor, "worker-1");
    assert_eq!(first_update.action, "accepted-update");
    assert_eq!(first_update.generation, 1);
    assert_eq!(first_update.pinned_parent, OLD_PARENT);
    let first_parent = first_update.new_parent.clone().ok_or("missing first update parent")?;
    assert_eq!(first_update.spent_microusd, Some(trace.call_cost_microusd));
    assert_eq!(moved.competitor, "worker-2");
    assert_eq!(moved.action, "moved-parent");
    assert_eq!(moved.boundary.as_deref(), Some("seal"));
    assert_eq!(moved.generation, 1);
    assert_eq!(moved.pinned_parent, OLD_PARENT);
    assert_eq!(moved.observed_parent.as_deref(), Some(first_parent.as_str()));
    assert_eq!(moved.outcome.as_deref(), Some("retrying"));
    assert_eq!(moved.spent_microusd, Some(trace.call_cost_microusd));
    assert_eq!(moved.successor_generation, Some(2));
    assert_eq!(moved.successor_parent.as_deref(), Some(first_parent.as_str()));
    assert_eq!(retry_update.competitor, moved.competitor);
    assert_eq!(retry_update.action, "accepted-update");
    assert_eq!(retry_update.generation, 2);
    assert_eq!(retry_update.pinned_parent, first_parent);
    assert_eq!(retry_update.spent_microusd, Some(trace.call_cost_microusd));

    factory_schema::with_factory_pool("archive-two-trace", |pool, _| async move {
        schema_setup(&pool).await?;
        let first_identity = setup_attempt_for_item(
            &pool, &uuid(820), "item-worker-1", &uuid(910),
            first_update.pinned_parent.as_str(), trace.work_item_budget_microusd,
            trace.attempt_reservation_microusd,
        ).await?;
        let mut retry_item = setup_attempt_for_item(
            &pool, &uuid(821), "item-worker-2", &uuid(911),
            moved.pinned_parent.as_str(), trace.work_item_budget_microusd,
            trace.attempt_reservation_microusd,
        ).await?;
        replay_accepted_update(&pool, &first_identity, &first_update, trace.call_cost_microusd).await?;
        let authorization = policy_for_item(
            &retry_item.work_item_id, u32::try_from(trace.generation_cap)?,
            u64::try_from(trace.attempt_reservation_microusd)?,
        ).authorize_retry(TURN, SCOPE)?;
        let ticket = reserve_next_call(
            &pool, &retry_item, trace.call_cost_microusd, "provider", "model", SCOPE,
        ).await?;
        settle_call(&pool, &ticket.ticket_id, moved.spent_microusd.ok_or("moved event has no spend")?).await?;
        let mut tx = pool.begin().await?;
        let outcome = retire_moved_parent_attempt(
            &mut tx,
            retirement(
                retry_item.clone(),
                moved.observed_parent.clone().ok_or("missing observed head")?,
                80_000,
            ),
            &authorization,
        ).await?;
        tx.commit().await?;
        let RetirementOutcome::Queued { successor, available_at_ms } = outcome else {
            return Err("two-worker moved-parent attempt was not retried".into());
        };
        assert_eq!(successor.work_item_generation, 2);
        assert_eq!(successor.parent.as_deref(), moved.successor_parent.as_deref());
        assert_eq!(available_at_ms, 80_000 + RETRY_DELAY_MS);
        let owner = "worker-2-generation-2";
        let claimed = sqlx::query(
            "UPDATE factory_pending_starts SET status='leased', lease_owner=$2,
             lease_expires_at=now()+interval '10 minutes', claim_generation=claim_generation+1
             WHERE id=$1::uuid AND status='retry' AND work_item_generation=2",
        ).bind(&retry_item.pending_start_id).bind(owner).execute(&pool).await?.rows_affected();
        assert_eq!(claimed, 1);
        retry_item = successor;
        retry_item.lease_owner = owner.to_owned();
        retry_item.claim_generation += 1;
        scarlett_runtime::pg::work_item_funding::adopt_current_retry(&pool, &retry_item).await?;
        replay_accepted_update(&pool, &retry_item, &retry_update, trace.call_cost_microusd).await?;

        let archive: (i64, i64, String, String, String, Option<String>, String, i64) = sqlx::query_as(
            "SELECT work_item_generation, attempt_ordinal, parent, observed_parent, outcome,
                    terminal_reason, boundary, claim_generation
             FROM factory_work_item_attempt_archive WHERE pending_start_id=$1::uuid",
        ).bind(&retry_item.pending_start_id).fetch_one(&pool).await?;
        assert_eq!(archive, (
            moved.generation, 1, moved.pinned_parent,
            moved.observed_parent.ok_or("missing observation")?,
            "retrying".into(), None, "seal".into(), 7,
        ));
        let ledger: (i64, i64, i64) = sqlx::query_as(
            "SELECT limit_microusd, reserved_microusd, spent_microusd
             FROM factory_work_item_funding WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3",
        ).bind(ORG).bind(PROJECT).bind(&retry_item.work_item_id).fetch_one(&pool).await?;
        assert_eq!(ledger, (trace.work_item_budget_microusd, 0, trace.call_cost_microusd * 2));
        let state: (String, i64, Option<String>) = sqlx::query_as(
            "SELECT status, work_item_generation, lease_owner FROM factory_pending_starts WHERE id=$1::uuid",
        ).bind(&retry_item.pending_start_id).fetch_one(&pool).await?;
        assert_eq!(state, ("completed".into(), 2, None));
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and a disposable loopback PostgreSQL database"]
async fn replays_three_competitor_constructed_input_against_postgres_archive_adapter() -> TestResult {
    let trace: ThreeTrace = serde_json::from_str(include_str!("fixtures/three_competitor_archive.json"))?;
    assert_eq!(trace.input_kind, "constructed-input-not-extracted-tlc-trace");
    assert_eq!(trace.source_log, "verification/scarlett-v4/checks/lifecycle/Three.log");
    assert_eq!(trace.specification, "ThreeSpec");
    assert_eq!(trace.scenario, "Parallel");
    assert_eq!(trace.variant, "normal");
    assert_eq!(trace.generation_cap, 2);
    assert_eq!(trace.work_item_budget_microusd, 4);
    assert_eq!(trace.attempt_reservation_microusd, 2);
    assert_eq!(trace.call_cost_microusd, 1);
    assert!(trace.events.iter().all(|event| {
        event.spent_microusd.is_none_or(|spent| spent <= trace.attempt_reservation_microusd)
    }));
    assert_eq!(
        trace.competitors.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["worker-1", "worker-2", "worker-3"]
    );
    assert_eq!(trace.events.len(), 4);

    let first_update = trace.events[0].clone();
    assert_eq!(first_update.competitor, "worker-1");
    assert_eq!(first_update.action, "accepted-update");
    assert_eq!(first_update.generation, 1);
    assert_eq!(first_update.pinned_parent, OLD_PARENT);
    let first_parent = first_update.new_parent.clone().ok_or("missing first accepted head")?;
    assert_eq!(first_update.spent_microusd, Some(trace.call_cost_microusd));

    let first_loss = trace.events.iter().find(|event| event.action == "moved-parent").cloned();
    let Some(first_loss) = first_loss else { return Err("missing moved-parent retry event".into()) };
    assert_eq!(first_loss.competitor, "worker-3");
    assert_eq!(first_loss.action, "moved-parent");
    assert_eq!(first_loss.boundary.as_deref(), Some("seal"));
    assert_eq!(first_loss.generation, 1);
    assert_eq!(first_loss.pinned_parent, first_update.pinned_parent);
    assert_eq!(first_loss.observed_parent.as_deref(), Some(first_parent.as_str()));
    assert_eq!(first_loss.outcome.as_deref(), Some("retrying"));
    assert_eq!(first_loss.spent_microusd, Some(trace.call_cost_microusd));
    assert_eq!(first_loss.successor_generation, Some(2));
    assert_eq!(first_loss.successor_parent.as_deref(), Some(first_parent.as_str()));

    let second_update = trace.events
        .iter()
        .skip_while(|event| event.competitor == first_update.competitor)
        .find(|event| event.action == "accepted-update")
        .cloned();
    let Some(second_update) = second_update else { return Err("missing competing accepted update".into()) };
    assert_eq!(second_update.pinned_parent, first_parent);
    let second_parent = second_update.new_parent.clone().ok_or("missing second accepted head")?;
    assert_eq!(second_update.spent_microusd, Some(trace.call_cost_microusd));

    let terminal_loss = trace.events.iter().rfind(|event| event.competitor == first_loss.competitor).cloned();
    let Some(terminal_loss) = terminal_loss else { return Err("missing retry competitor terminal event".into()) };
    assert_eq!(terminal_loss.action, "moved-parent");
    assert_eq!(terminal_loss.boundary.as_deref(), Some("seal"));
    assert_eq!(terminal_loss.generation, 2);
    assert_eq!(terminal_loss.pinned_parent, first_parent);
    assert_eq!(terminal_loss.observed_parent.as_deref(), Some(second_parent.as_str()));
    assert_eq!(terminal_loss.outcome.as_deref(), Some("exhausted-generation"));
    assert_eq!(terminal_loss.spent_microusd, Some(trace.call_cost_microusd));
    assert_eq!(terminal_loss.terminal_reason.as_deref(), Some("generation-exhausted"));

    factory_schema::with_factory_pool("archive-three-trace", |pool, _| async move {
        schema_setup(&pool).await?;
        let first_identity = setup_attempt_for_item(
            &pool, &uuid(810), "item-worker-1", &uuid(900),
            first_update.pinned_parent.as_str(),
            trace.work_item_budget_microusd, trace.attempt_reservation_microusd,
        ).await?;
        let second_identity = setup_attempt_for_item(
            &pool, &uuid(811), "item-worker-2", &uuid(901),
            second_update.pinned_parent.as_str(),
            trace.work_item_budget_microusd, trace.attempt_reservation_microusd,
        ).await?;
        let mut work_item = setup_attempt_for_item(
            &pool, &uuid(812), "item-worker-3", &uuid(902),
            first_loss.pinned_parent.as_str(),
            trace.work_item_budget_microusd, trace.attempt_reservation_microusd,
        ).await?;
        replay_accepted_update(&pool, &first_identity, &first_update, trace.call_cost_microusd).await?;
        let authorization = policy_for_item(
            &work_item.work_item_id,
            u32::try_from(trace.generation_cap)?,
            u64::try_from(trace.attempt_reservation_microusd)?,
        )
        .authorize_retry(TURN, SCOPE)?;

        let first_ticket = reserve_next_call(
            &pool,
            &work_item,
            trace.call_cost_microusd,
            "provider",
            "model",
            SCOPE,
        )
        .await?;
        settle_call(
            &pool,
            &first_ticket.ticket_id,
            first_loss.spent_microusd.ok_or("first loss has no call charge")?,
        )
        .await?;
        let first_retirement = retirement(
            work_item.clone(),
            first_loss
                .observed_parent
                .clone()
                .ok_or("missing observed parent at first loss")?,
            60_000,
        );
        let first_result = {
            let mut tx = pool.begin().await?;
            let result = retire_moved_parent_attempt(&mut tx, first_retirement, &authorization).await?;
            tx.commit().await?;
            result
        };
        let RetirementOutcome::Queued { successor, available_at_ms } = first_result else {
            return Err("first moved-parent competitor was not retried".into());
        };
        assert_eq!(
            successor.work_item_generation,
            first_loss.successor_generation.ok_or("missing successor generation")?
        );
        assert_eq!(successor.parent.as_deref(), first_loss.successor_parent.as_deref());
        assert_eq!(
            available_at_ms,
            60_000 + RETRY_DELAY_MS
        );

        replay_accepted_update(&pool, &second_identity, &second_update, trace.call_cost_microusd).await?;

        let next_owner = "worker-3-generation-2";
        let pending_id = work_item.pending_start_id.clone();
        let claimed = sqlx::query(
            "UPDATE factory_pending_starts
             SET status = 'leased', lease_owner = $2,
                 lease_expires_at = now() + interval '10 minutes', claim_generation = claim_generation + 1,
                 updated_at = now()
             WHERE id = $1::uuid AND status = 'retry' AND work_item_generation = $3",
        )
        .bind(&pending_id)
        .bind(next_owner)
        .bind(successor.work_item_generation)
        .execute(&pool)
        .await?
        .rows_affected();
        assert_eq!(claimed, 1);
        work_item = successor;
        work_item.lease_owner = next_owner.to_owned();
        work_item.claim_generation += 1;
        scarlett_runtime::pg::work_item_funding::adopt_current_retry(&pool, &work_item).await?;

        let second_ticket = reserve_next_call(
            &pool,
            &work_item,
            trace.call_cost_microusd,
            "provider",
            "model",
            SCOPE,
        )
        .await?;
        settle_call(
            &pool,
            &second_ticket.ticket_id,
            terminal_loss.spent_microusd.ok_or("terminal loss has no call charge")?,
        )
        .await?;
        let terminal_retirement = retirement(
            work_item.clone(),
            terminal_loss
                .observed_parent
                .clone()
                .ok_or("missing observed parent at terminal loss")?,
            70_000,
        );
        let terminal_result = {
            let mut tx = pool.begin().await?;
            let result = retire_moved_parent_attempt(&mut tx, terminal_retirement, &authorization).await?;
            tx.commit().await?;
            result
        };
        assert_eq!(
            terminal_result,
            RetirementOutcome::Exhausted { reason: ExhaustionReason::GenerationExhausted }
        );
        assert_eq!(terminal_loss.outcome.as_deref(), Some("exhausted-generation"));

        let mut tx = pool.begin().await?;
        let archives: Vec<(i64, i64, String, String, String, Option<String>, String, i64, serde_json::Value)> = sqlx::query_as(
            "SELECT work_item_generation, attempt_ordinal, parent, observed_parent, outcome,
                    terminal_reason, boundary, claim_generation, effect_history
             FROM factory_work_item_attempt_archive
             WHERE pending_start_id = $1::uuid ORDER BY work_item_generation, attempt_ordinal",
        )
        .bind(&pending_id)
        .fetch_all(&mut *tx)
        .await?;
        let effect_history = serde_json::json!({
            "candidateTree": "tree-1",
            "artifactId": "artifact-1",
            "branch": format!("workers/{}", work_item.work_item_id)
        });
        assert_eq!(archives, vec![
                (1, 1, OLD_PARENT.into(), first_parent.clone(), "retrying".into(), None, "seal".into(), 7,
                effect_history.clone()),
            (2, 2, first_parent.clone(), second_parent.clone(), "exhausted-generation".into(),
                Some("generation-exhausted".into()), "seal".into(), 8, effect_history),
        ]);
        let pending: (String, i64, String, i64, Option<String>, bool) = sqlx::query_as(
            "SELECT status, work_item_generation, observed_parent, attempt_ordinal,
                    lease_owner, lease_expires_at IS NULL
             FROM factory_pending_starts WHERE id = $1::uuid",
        )
            .bind(&pending_id)
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(pending.0, "failed");
        assert_eq!(pending.1, 2);
        assert_eq!(pending.2, first_parent);
        assert_eq!(pending.3, 2);
        assert_eq!(pending.4, None);
        assert!(pending.5);

        let ledger: (i64, i64, i64) = sqlx::query_as(
            "SELECT limit_microusd, reserved_microusd, spent_microusd
             FROM factory_work_item_funding
             WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(&work_item.work_item_id)
        .fetch_one(&mut *tx)
        .await?;
        let expected_spent = trace
            .events
            .iter()
            .filter(|event| event.competitor == first_loss.competitor)
            .try_fold(0_i64, |total, event| {
                total
                    .checked_add(event.spent_microusd.ok_or("competitor event missing spend")?)
                    .ok_or("competitor spend overflow")
            })?;
        assert_eq!(ledger, (trace.work_item_budget_microusd, 0, expected_spent));
        let reservations: Vec<(i64, i64, String, i64)> = sqlx::query_as(
            "SELECT work_item_generation, attempt_ordinal, status, remaining_microusd
             FROM factory_work_item_funding_reservations
             WHERE pending_start_id = $1::uuid ORDER BY work_item_generation, attempt_ordinal",
        )
        .bind(&pending_id)
        .fetch_all(&mut *tx)
        .await?;
        assert_eq!(reservations, vec![(1, 1, "released".into(), 0), (2, 2, "released".into(), 0)]);
        let accepted_ids: Vec<String> = trace.competitors.iter()
            .enumerate()
            .filter(|(_, competitor)| trace.events.iter().any(|event| event.competitor == competitor.as_str() && event.action == "accepted-update"))
            .map(|(index, _)| uuid(810 + index as u64))
            .collect();
        let accepted_states: Vec<(String, String, i64, i64, i64)> = sqlx::query_as(
            "SELECT p.id::text, p.status, p.work_item_generation,
                    f.reserved_microusd, f.spent_microusd
             FROM factory_pending_starts p
             JOIN factory_run_bindings b ON b.id::text = p.binding_id
             JOIN factory_work_item_funding f ON f.org_id = p.org_id
                  AND f.factory_project_id = p.factory_project_id
                  AND f.work_item_id = b.work_item_id
             WHERE p.id::text = ANY($1::text[]) ORDER BY p.id",
        )
        .bind(&accepted_ids)
        .fetch_all(&mut *tx)
        .await?;
        let expected_accepted_states = trace.competitors.iter()
            .enumerate()
            .filter_map(|(index, competitor)| {
                let accepted_events: Vec<_> = trace.events.iter()
                    .filter(|event| event.competitor.as_str() == competitor.as_str() && event.action == "accepted-update")
                    .collect();
                let terminal_event = accepted_events.last()?;
                let spent = accepted_events.iter().try_fold(0_i64, |total, event| {
                    total.checked_add(event.spent_microusd?)
                })?;
                Some((uuid(810 + index as u64), "completed".to_owned(), terminal_event.generation, 0, spent))
            })
            .collect::<Vec<_>>();
        let mut expected_accepted_states = expected_accepted_states;
        expected_accepted_states.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(accepted_states, expected_accepted_states);
        let calls: Vec<(i64, String, Option<i64>)> = sqlx::query_as(
            "SELECT work_item_generation, status, actual_microusd
             FROM factory_work_item_funding_tickets WHERE pending_start_id = $1::uuid
             ORDER BY work_item_generation, call_number",
        )
        .bind(&pending_id)
        .fetch_all(&mut *tx)
        .await?;
        let expected_calls = trace.events.iter()
            .filter(|event| event.competitor == first_loss.competitor)
            .map(|event| (
                event.generation,
                "settled".to_owned(),
                event.spent_microusd,
            ))
            .collect::<Vec<_>>();
        assert_eq!(calls, expected_calls);
        let all_funding: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT work_item_id, reserved_microusd, spent_microusd
             FROM factory_work_item_funding
             WHERE org_id = $1 AND factory_project_id = $2
             ORDER BY work_item_id",
        )
        .bind(ORG)
        .bind(PROJECT)
        .fetch_all(&mut *tx)
        .await?;
        let expected_funding = trace
            .competitors
            .iter()
            .map(|competitor| {
                let spent = trace
                    .events
                    .iter()
                    .filter(|event| event.competitor == *competitor)
                    .try_fold(0_i64, |total, event| {
                        total
                            .checked_add(event.spent_microusd.ok_or("competitor event missing spend")?)
                            .ok_or("competitor spend overflow")
                    })?;
                Ok((format!("item-{competitor}"), 0, spent))
            })
            .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
        assert_eq!(all_funding, expected_funding);
        let terminal_states: Vec<(String, i64, String)> = sqlx::query_as(
            "SELECT b.work_item_id, p.work_item_generation, p.status
             FROM factory_pending_starts p
             JOIN factory_run_bindings b ON b.id::text = p.binding_id
             ORDER BY b.work_item_id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let expected_terminal_states = trace
            .competitors
            .iter()
            .map(|competitor| {
                let terminal_event = trace
                    .events
                    .iter()
                    .filter(|event| &event.competitor == competitor)
                    .last()
                    .ok_or("competitor has no terminal trace event")?;
                let terminal_outcome = if terminal_event.action == "accepted-update" {
                    Some("accepted")
                } else {
                    terminal_event.outcome.as_deref()
                };
                let (generation, status) = match terminal_outcome {
                    Some("accepted") => (terminal_event.generation, "completed"),
                    Some("retrying") => (terminal_event.successor_generation.ok_or("retrying competitor has no successor")?, "retry"),
                    Some("exhausted-generation" | "exhausted-budget") => (terminal_event.generation, "failed"),
                    _ => return Err("competitor trace does not identify a terminal state".into()),
                };
                Ok((format!("item-{competitor}"), generation, status.to_owned()))
            })
            .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
        assert_eq!(terminal_states, expected_terminal_states);
        tx.rollback().await?;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and a disposable loopback PostgreSQL database"]
async fn moved_parent_archives_and_queues_only_a_funded_successor() -> TestResult {
    factory_schema::with_factory_pool("attemptarchive", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_attempt(&pool, &uuid(801), 200, 100).await?;
        let authorization = policy(3, 100).authorize_retry(TURN, SCOPE)?;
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
        let authorization = policy(3, 100).authorize_retry(TURN, SCOPE)?;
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
        let authorization = policy(3, 100).authorize_retry(TURN, SCOPE)?;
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
        let authorization = policy(1, 100).authorize_retry(TURN, SCOPE)?;
        let outcome = retire(&pool, identity.clone(), &authorization, 20_000).await?;
        assert_eq!(outcome, RetirementOutcome::Exhausted { reason: ExhaustionReason::GenerationExhausted });
        let row: (String, Option<String>) = sqlx::query_as(
            "SELECT outcome, terminal_reason FROM factory_work_item_attempt_archive
             WHERE pending_start_id = $1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row, ("exhausted-generation".into(), Some("generation-exhausted".into())));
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
async fn insufficient_successor_budget_rolls_back_lineage_before_terminal_archive() -> TestResult {
    factory_schema::with_factory_pool("archivebudget", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_attempt(&pool, &uuid(803), 80, 80).await?;
        let ticket = reserve_next_call(&pool, &identity, 40, "provider", "model", SCOPE).await?;
        settle_call(&pool, &ticket.ticket_id, 30).await?;
        let authorization = policy(3, 100).authorize_retry(TURN, SCOPE)?;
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
