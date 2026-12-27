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
            AttemptIdentity, adopt_current_retry, release_retry, reserve_initial_attempt,
            reserve_next_call, set_work_item_limit, settle_call,
        },
    },
    run_start::lineage::{PendingAttemptIdentity, bind_initial_attempt},
};
use sqlx::PgPool;

#[allow(dead_code)]
#[path = "support/factory_schema.rs"]
mod factory_schema;

type TestResult = Result<(), Box<dyn Error>>;

const ORG: &str = "org-archive-three";
const PROJECT: &str = "project-archive-three";
const OWNER: &str = "lease-owner";
const SCOPE: &str = "billing-main";
const TURN: &str = "kickoff:item-archive-three";
const RETRY_DELAY_MS: i64 = 250;
const OLD_PARENT: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const THREE_TRACE: &str = include_str!("fixtures/three_competitor_archive.json");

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

fn uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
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
    scarlett_runtime::pg::factory_attempt_archive::ensure_schema_in(&mut tx).await?;
    tx.commit().await?;
    Ok(())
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
    release_retry(pool, identity).await?;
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

async fn retire(
    pool: &PgPool,
    identity: AttemptIdentity,
    observed_parent: String,
    authorization: &scarlett_runtime::funding_policy::FundingAuthorization,
    now_ms: i64,
) -> Result<RetirementOutcome, Box<dyn Error>> {
    let mut tx = pool.begin().await?;
    let result = retire_moved_parent_attempt(
        &mut tx,
        retirement(identity, observed_parent, now_ms),
        authorization,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and a disposable loopback PostgreSQL database"]
async fn replays_three_competitor_constructed_lifecycle_against_postgres_archive_adapter()
-> TestResult {
    let trace: ThreeTrace = serde_json::from_str(THREE_TRACE)?;
    assert_eq!(
        trace.input_kind,
        "constructed-input-not-extracted-tlc-trace"
    );
    assert_eq!(
        trace.source_log,
        "verification/scarlett-v4/checks/lifecycle/Three.log"
    );
    assert_eq!(trace.specification, "ThreeSpec");
    assert_eq!(trace.scenario, "Parallel");
    assert_eq!(trace.variant, "normal");
    assert_eq!(trace.generation_cap, 2);
    assert_eq!(trace.work_item_budget_microusd, 4);
    assert_eq!(trace.attempt_reservation_microusd, 2);
    assert_eq!(trace.call_cost_microusd, 1);
    assert!(trace.events.iter().all(|event| {
        event
            .spent_microusd
            .is_none_or(|spent| spent <= trace.attempt_reservation_microusd)
    }));
    assert_eq!(
        trace
            .competitors
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["worker-1", "worker-2", "worker-3"]
    );
    assert_eq!(trace.events.len(), 4);

    let first_update = trace.events[0].clone();
    assert_eq!(first_update.competitor, "worker-1");
    assert_eq!(first_update.action, "accepted-update");
    assert_eq!(first_update.generation, 1);
    assert_eq!(first_update.pinned_parent, OLD_PARENT);
    let first_parent = first_update
        .new_parent
        .clone()
        .ok_or("missing first accepted head")?;
    assert_eq!(first_update.spent_microusd, Some(trace.call_cost_microusd));

    let first_loss = trace
        .events
        .iter()
        .find(|event| event.action == "moved-parent")
        .cloned();
    let Some(first_loss) = first_loss else {
        return Err("missing moved-parent retry event".into());
    };
    assert_eq!(first_loss.competitor, "worker-3");
    assert_eq!(first_loss.action, "moved-parent");
    assert_eq!(first_loss.boundary.as_deref(), Some("seal"));
    assert_eq!(first_loss.generation, 1);
    assert_eq!(first_loss.pinned_parent, first_update.pinned_parent);
    assert_eq!(
        first_loss.observed_parent.as_deref(),
        Some(first_parent.as_str())
    );
    assert_eq!(first_loss.outcome.as_deref(), Some("retrying"));
    assert_eq!(first_loss.spent_microusd, Some(trace.call_cost_microusd));
    assert_eq!(first_loss.successor_generation, Some(2));
    assert_eq!(
        first_loss.successor_parent.as_deref(),
        Some(first_parent.as_str())
    );

    let second_update = trace
        .events
        .iter()
        .skip_while(|event| event.competitor == first_update.competitor)
        .find(|event| event.action == "accepted-update")
        .cloned();
    let Some(second_update) = second_update else {
        return Err("missing competing accepted update".into());
    };
    assert_eq!(second_update.competitor, "worker-2");
    assert_eq!(second_update.pinned_parent, first_parent);
    let second_parent = second_update
        .new_parent
        .clone()
        .ok_or("missing second accepted head")?;
    assert_eq!(second_update.spent_microusd, Some(trace.call_cost_microusd));

    let terminal_loss = trace
        .events
        .iter()
        .rfind(|event| event.competitor == first_loss.competitor)
        .cloned();
    let Some(terminal_loss) = terminal_loss else {
        return Err("missing retry competitor terminal event".into());
    };
    assert_eq!(terminal_loss.action, "moved-parent");
    assert_eq!(terminal_loss.boundary.as_deref(), Some("seal"));
    assert_eq!(terminal_loss.generation, 2);
    assert_eq!(terminal_loss.pinned_parent, first_parent);
    assert_eq!(
        terminal_loss.observed_parent.as_deref(),
        Some(second_parent.as_str())
    );
    assert_eq!(
        terminal_loss.outcome.as_deref(),
        Some("exhausted-generation")
    );
    assert_eq!(terminal_loss.spent_microusd, Some(trace.call_cost_microusd));
    assert_eq!(
        terminal_loss.terminal_reason.as_deref(),
        Some("generation-exhausted")
    );

    let call_cost_microusd = trace.call_cost_microusd;
    factory_schema::with_factory_pool("archive-three-trace", |pool, _| async move {
        schema_setup(&pool).await?;
        let first_identity = setup_attempt_for_item(
            &pool,
            &uuid(810),
            "item-worker-1",
            &uuid(900),
            first_update.pinned_parent.as_str(),
            trace.work_item_budget_microusd,
            trace.attempt_reservation_microusd,
        )
        .await?;
        let second_identity = setup_attempt_for_item(
            &pool,
            &uuid(811),
            "item-worker-2",
            &uuid(901),
            second_update.pinned_parent.as_str(),
            trace.work_item_budget_microusd,
            trace.attempt_reservation_microusd,
        )
        .await?;
        let mut work_item = setup_attempt_for_item(
            &pool,
            &uuid(812),
            "item-worker-3",
            &uuid(902),
            first_loss.pinned_parent.as_str(),
            trace.work_item_budget_microusd,
            trace.attempt_reservation_microusd,
        )
        .await?;
        replay_accepted_update(&pool, &first_identity, &first_update, call_cost_microusd).await?;
        let authorization = policy_for_item(
            &work_item.work_item_id,
            u32::try_from(trace.generation_cap)?,
            u64::try_from(trace.attempt_reservation_microusd)?,
        )
        .authorize(
            FundedRun {
                logical_turn_id: TURN,
                org_id: ORG,
                project_id: PROJECT,
                work_item_id: &work_item.work_item_id,
            },
            SCOPE,
        )?;

        let first_ticket = reserve_next_call(
            &pool,
            &work_item,
            call_cost_microusd,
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
        let first_result = retire(
            &pool,
            work_item.clone(),
            first_loss
                .observed_parent
                .clone()
                .ok_or("missing observed parent at first loss")?,
            &authorization,
            60_000,
        )
        .await?;
        let RetirementOutcome::Queued {
            successor,
            available_at_ms,
        } = first_result
        else {
            return Err("first moved-parent competitor was not retried".into());
        };
        assert_eq!(
            successor.work_item_generation,
            first_loss
                .successor_generation
                .ok_or("missing successor generation")?
        );
        assert_eq!(
            successor.parent.as_deref(),
            first_loss.successor_parent.as_deref()
        );
        assert_eq!(available_at_ms, 60_000 + RETRY_DELAY_MS);

        replay_accepted_update(
            &pool,
            &second_identity,
            &second_update,
            call_cost_microusd,
        )
        .await?;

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
        adopt_current_retry(&pool, &work_item).await?;

        let second_ticket = reserve_next_call(
            &pool,
            &work_item,
            call_cost_microusd,
            "provider",
            "model",
            SCOPE,
        )
        .await?;
        settle_call(
            &pool,
            &second_ticket.ticket_id,
            terminal_loss
                .spent_microusd
                .ok_or("terminal loss has no call charge")?,
        )
        .await?;
        let terminal_result = retire(
            &pool,
            work_item.clone(),
            terminal_loss
                .observed_parent
                .clone()
                .ok_or("missing observed parent at terminal loss")?,
            &authorization,
            70_000,
        )
        .await?;
        assert_eq!(
            terminal_result,
            RetirementOutcome::Exhausted {
                reason: ExhaustionReason::GenerationExhausted
            }
        );

        let mut tx = pool.begin().await?;
        let archives: Vec<(
            i64,
            i64,
            String,
            String,
            String,
            Option<String>,
            String,
            i64,
            serde_json::Value,
        )> = sqlx::query_as(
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
        assert_eq!(
            archives,
            vec![
                (
                    1,
                    1,
                    OLD_PARENT.into(),
                    first_parent.clone(),
                    "retrying".into(),
                    None,
                    "seal".into(),
                    7,
                    effect_history.clone()
                ),
                (
                    2,
                    2,
                    first_parent.clone(),
                    second_parent.clone(),
                    "exhausted-generation".into(),
                    Some("generation-exhausted".into()),
                    "seal".into(),
                    8,
                    effect_history
                ),
            ]
        );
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
        assert_eq!(
            reservations,
            vec![(1, 1, "released".into(), 0), (2, 2, "released".into(), 0)]
        );
        let accepted_ids: Vec<String> = trace
            .competitors
            .iter()
            .enumerate()
            .filter(|(_, competitor)| {
                trace.events.iter().any(|event| {
                    event.competitor == **competitor && event.action == "accepted-update"
                })
            })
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
        let mut expected_accepted_states = trace
            .competitors
            .iter()
            .enumerate()
            .filter_map(|(index, competitor)| {
                let accepted_events: Vec<_> = trace
                    .events
                    .iter()
                    .filter(|event| {
                        event.competitor == *competitor && event.action == "accepted-update"
                    })
                    .collect();
                let terminal_event = accepted_events.last()?;
                let spent = accepted_events
                    .iter()
                    .try_fold(0_i64, |total, event| total.checked_add(event.spent_microusd?))?;
                Some((
                    uuid(810 + index as u64),
                    "completed".to_owned(),
                    terminal_event.generation,
                    0,
                    spent,
                ))
            })
            .collect::<Vec<_>>();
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
        let expected_calls = trace
            .events
            .iter()
            .filter(|event| event.competitor == first_loss.competitor)
            .map(|event| {
                (
                    event.generation,
                    "settled".to_owned(),
                    event.spent_microusd,
                )
            })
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
        assert_eq!(
            terminal_states,
            vec![
                ("item-worker-1".into(), 1, "completed".into()),
                ("item-worker-2".into(), 1, "completed".into()),
                ("item-worker-3".into(), 2, "failed".into()),
            ]
        );
        tx.rollback().await?;
        Ok(())
    })
    .await
}
