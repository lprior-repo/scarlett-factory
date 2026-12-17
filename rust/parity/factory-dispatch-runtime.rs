use super::Feed;
use super::ProjectReads;
use super::factory_intake_registry::registry_snapshot;
use super::factory_intake_sample::{CARD_SQL, card_wire_for_facts};
use super::factory_mastra_api_agent_controller::{Registry, TurnMeter, TurnRuntime};
use super::factory_route_dispatch_supervisor::{self, PumpOutcome};
use super::factory_webhooks::authoring;
use factory_board_engine::attach_linked::pull_request_review_phase;
use factory_board_engine::board::{Board, Boards};
use factory_board_engine::card_facts::card_rule_facts;
use factory_board_engine::factory_contract::has_pull_request;
use factory_board_engine::phase_automation::{
    Decision as PhaseDecision, StageEntry, WorkItem, starts_in_auto_phase,
};
use factory_board_engine::rule_group::JsRuleEvaluator;
use factory_dispatcher::effects::{
    DispatchAttempt, PgDecisionStore, SystemClock, dispatch_decision,
};
use factory_dispatcher::pending_store::PgPendingStartStore;
use factory_dispatcher::serve::{PendingHandler, PendingStartDisposition, Serve, serve};
use factory_dispatcher::{Dispatcher, LEASE_MS};
use factory_feed::memory_broker::MemoryBroker;
use factory_live_sessions::live_runs::LiveRunRegistry;
use factory_run_start::StartError;
use factory_run_start::kickoff::kickoff_run_id;
use factory_run_start::pending_start::{PendingStart, PendingStartStore};
use mastra_contracts::factory_dispatch_errors::FailureCode;
use mastra_contracts::factory_dispatch_settle::AttemptError;
use mastra_pg::factory_dispatch_admission::{
    Actor, AdmissionGate, GateDecision, ItemGate, admission,
};
use mastra_pg::factory_dispatch_leases::{
    DeferredDecisionRow, LeaseClaim, LeaseIdentity, claim_gitlab_authoring,
    propose_deferred_decision,
};
use mastra_pg::factory_dispatch_settle::Admission;
use mastra_pg::factory_dispatch_settle::DecisionEffects;
use mastra_pg::factory_open_runs::{self as runs, FactoryOpenRun};
use scarlett_events_rs::{RunEnd, RunOutcome, Usage};
use serde_json::{Map, Value};
use sqlx::PgPool;
use sqlx::Row;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

type DispatchError = Box<dyn std::error::Error + Send + Sync>;
#[derive(Clone)]
pub(crate) struct Runtime {
    pub(super) registry: Arc<Registry>,
    pub(super) turns: Arc<TurnRuntime>,
    pub(super) live_runs: Arc<LiveRunRegistry>,
}

impl Runtime {
    pub(crate) fn new(pool: PgPool, shutdown: watch::Receiver<bool>) -> Self {
        let live_runs = Arc::new(LiveRunRegistry::default());
        Self {
            registry: Arc::new(Registry::new(shutdown)),
            turns: Arc::new(TurnRuntime::from_env(pool, live_runs.clone())),
            live_runs,
        }
    }

    pub(crate) async fn run(
        self,
        storage: ProjectReads,
        feed: Arc<Feed>,
        mut shutdown: watch::Receiver<bool>,
    ) -> u64 {
        let approvals = run_approvals(
            storage.pool.clone(),
            feed.clone(),
            shutdown.clone(),
            self.turns.enabled(),
        );
        let owner = format!("factory:{}", uuid::Uuid::new_v4());
        let mut dispatcher = Dispatcher::with_ledger(
            owner.clone(),
            storage.pool.clone(),
            storage.dispatch_limits,
            storage.run_slots.clone(),
        )
        .with_supported_claims("local");
        let effects = Effects {
            runtime: self,
            storage,
            feed,
            owner: owner.clone(),
        };
        let broker = MemoryBroker::new();
        let route_shutdown = shutdown.clone();
        let worker = serve(Serve {
            dispatcher: &mut dispatcher,
            broker: &broker,
            origin: &owner,
            wake: Arc::new(tokio::sync::Notify::new()),
            shutdown: &mut shutdown,
            decision_effects: &effects,
            pending_handler: &effects,
        });
        if effects.storage.gitlab.is_some() {
            let route_effects = effects.clone();
            let route_wake = tokio::sync::Notify::new();
            let routes =
                factory_route_dispatch_supervisor::run(&route_wake, route_shutdown, || {
                    route_effects.poll_authoring()
                });
            let (proposed, settled, _) = tokio::join!(approvals, worker, routes);
            proposed + settled
        } else {
            let (proposed, settled) = tokio::join!(approvals, worker);
            proposed + settled
        }
    }
}

#[derive(Clone)]
struct Effects {
    runtime: Runtime,
    storage: ProjectReads,
    feed: Arc<Feed>,
    owner: String,
}

impl Effects {
    async fn poll_authoring(&self) -> sqlx::Result<PumpOutcome> {
        let pool = &self.storage.pool;
        let now = SystemClock::now_ms();
        let lease = LeaseClaim {
            owner_id: &self.owner,
            now_ms: now,
            lease_expires_at_ms: now + LEASE_MS,
            limit: 1,
        };
        let Some(row) = claim_gitlab_authoring(pool, lease, "local").await?.pop() else {
            return Ok(PumpOutcome::Idle(None));
        };
        let attempt = DispatchAttempt {
            owner_id: &self.owner,
            cycle_now_ms: now,
            clock: &SystemClock,
            lease_ms: LEASE_MS,
        };
        dispatch_decision(&PgDecisionStore { pool }, self, &row, attempt)
            .await
            .map_err(|err| sqlx::Error::Protocol(format!("GitLab decision settlement: {err:?}")))?;
        self.feed.touch(&row.factory_project_id);
        Ok(PumpOutcome::Settled)
    }
}

impl DecisionEffects for Effects {
    async fn admit(&self, row: &DeferredDecisionRow) -> Result<Admission, AttemptError> {
        admit(
            &self.storage.pool,
            &row.org_id,
            &row.factory_project_id,
            row.work_item_id.as_deref(),
            row.actor.as_ref(),
            &row.decision,
        )
        .await
        .map_err(|e| AttemptError::plain(e.to_string()))
    }

    async fn prepare(&self, row: &DeferredDecisionRow) -> Result<(), AttemptError> {
        if row.org_id != "local" {
            return Err(AttemptError::plain(
                "Cannot dispatch another tenant's decision",
            ));
        }
        Ok(())
    }

    async fn execute(&self, row: &DeferredDecisionRow, now: i64) -> Result<(), AttemptError> {
        if authoring::is_follow_up(row) {
            return authoring::retry(&self.storage, row).await;
        }
        let status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM factory_pending_starts
             WHERE org_id=$1 AND factory_project_id=$2 AND kickoff_key=$3",
        )
        .bind(&row.org_id)
        .bind(&row.factory_project_id)
        .bind(super::factory_decision_kickoff::kickoff_key(row))
        .fetch_optional(&self.storage.pool)
        .await
        .map_err(|e| AttemptError::plain(e.to_string()))?;
        match status.as_deref() {
            Some("sent") => return Ok(()),
            Some("failed") => {
                return Err(AttemptError::Failed {
                    code: FailureCode::RunFailed,
                    rule_rejected_settled: true,
                    message: "Factory provider run exhausted its retries".to_owned(),
                });
            }
            None if !super::factory_decision_kickoff::enqueue(&self.storage, &self.feed, row)
                .await? =>
            {
                return Ok(());
            }
            _ => {}
        }
        Err(AttemptError::Postponed {
            available_at_ms: Some(now.saturating_add(1000)),
        })
    }
}

fn storage_error(error: impl std::fmt::Display) -> StartError {
    StartError::unknown(error.to_string())
}

fn event_run(run: &FactoryOpenRun, attempt: i64) -> scarlett_events_rs::Run<'_> {
    scarlett_events_rs::Run {
        run_id: &run.kickoff_id,
        org_id: &run.org_id,
        factory_project_id: &run.factory_project_id,
        work_item_id: &run.work_item_id,
        role: &run.role,
        attempt,
    }
}

fn noted(result: Result<bool, scarlett_events_rs::EventError>) {
    if let Err(error) = result {
        tracing::warn!(%error, "Could not record Scarlett outcome event");
    }
}

async fn record_end(pool: &PgPool, run: &FactoryOpenRun, attempt: i64, at: i64, end: RunEnd<'_>) {
    noted(scarlett_events_rs::record_run_end(pool, &event_run(run, attempt), at, &end).await);
}

fn interrupted() -> RunEnd<'static> {
    RunEnd {
        outcome: RunOutcome::Interrupted,
        failure: None,
        model: None,
        usage: None,
    }
}

fn metered_end(meter: &TurnMeter, failed: bool) -> RunEnd<'_> {
    let outcome = match (failed, meter.interrupted) {
        (false, _) => RunOutcome::Complete,
        (true, true) => RunOutcome::Interrupted,
        (true, false) => RunOutcome::Error,
    };
    let usage = Usage {
        tokens: meter.tokens().and_then(|tokens| i64::try_from(tokens).ok()),
        cost_usd: meter.cost_usd(),
    };
    RunEnd {
        outcome,
        failure: meter.failure.filter(|_| outcome == RunOutcome::Error),
        model: meter.model.as_deref(),
        usage: (usage.tokens.is_some() || usage.cost_usd.is_some()).then_some(usage),
    }
}

impl PendingHandler for Effects {
    fn changed(&self, project: &str) {
        self.feed.touch(project);
    }

    async fn run(&self, record: PendingStart) -> Result<PendingStartDisposition, StartError> {
        let pool = &self.storage.pool;
        let message = record
            .message
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| {
                StartError::failed(
                    FailureCode::NotificationDeliveryFailed,
                    "Empty kickoff message",
                )
            })?;
        let mut store = PgPendingStartStore {
            pool: pool.clone(),
            owner_id: self.owner.clone(),
        };
        let active = store.active_binding(&record).await?.ok_or_else(|| {
            StartError::failed(
                FailureCode::SessionUnavailable,
                "Binding unavailable or revoked",
            )
        })?;
        if active.org_id != "local" || active.started_by.as_deref() != Some("local") {
            return Err(StartError::failed(
                FailureCode::RunUserUnauthenticated,
                "Invalid session owner",
            ));
        }
        let binding = &active.run;
        match self
            .runtime
            .turns
            .ready_for_binding(&self.runtime.registry, &self.storage, binding)
            .await
        {
            Ok(()) => {}
            Err(super::factory_mastra_api_agent_controller::TurnReadinessError::ModelUnavailable)
            | Err(super::factory_mastra_api_agent_controller::TurnReadinessError::CredentialUnavailable) => {
                return Ok(PendingStartDisposition::Defer {
                    available_at_ms: SystemClock::now_ms().saturating_add(5_000),
                });
            }
            Err(super::factory_mastra_api_agent_controller::TurnReadinessError::SessionUnavailable) => {
                return Err(StartError::failed(
                    FailureCode::SessionUnavailable,
                    "Binding session unavailable or mismatched",
                ));
            }
            Err(super::factory_mastra_api_agent_controller::TurnReadinessError::ThreadReserved) => {
                return Err(StartError::failed(
                    FailureCode::RunConfigurationInvalid,
                    super::factory_mastra_api_agent_generate::RESERVED_QUEUE_THREAD_ERROR,
                ));
            }
            Err(super::factory_mastra_api_agent_controller::TurnReadinessError::Internal) => {
                return Err(StartError::unknown("Controller model preflight failed"));
            }
        }
        let branch: String = sqlx::query_scalar(
            "SELECT branch FROM factory_run_bindings WHERE id=$1::uuid AND status='active' AND org_id=$2 AND factory_project_id=$3 AND stop_requested_at IS NULL"
        ).bind(&binding.id).bind(&record.org_id).bind(&record.factory_project_id)
            .fetch_one(pool).await.map_err(storage_error)?;
        let now = SystemClock::now_ms();
        let run = FactoryOpenRun {
            kickoff_id: kickoff_run_id(&record.id, record.attempts),
            binding_id: binding.id.clone(),
            role: active.role,
            started_by: "local".into(),
            org_id: active.org_id,
            factory_project_id: active.factory_project_id,
            work_item_id: active.work_item_id,
            work_item_name: active.title,
            session_id: binding.session_id.clone(),
            thread_id: binding.thread_id.clone(),
            branch,
            owner_id: Some(self.owner.clone()),
            heartbeat_at: Some(now),
            started_at: Some(now),
        };
        for attempt in (1..record.attempts).rev() {
            let prior = kickoff_run_id(&record.id, attempt);
            let Some(view) = runs::get(pool, &prior).await.map_err(storage_error)? else {
                continue;
            };
            if view.end.is_none() {
                runs::end(pool, &prior, "interrupted", now)
                    .await
                    .map_err(storage_error)?;
                record_end(pool, &view.run, attempt, now, interrupted()).await;
            }
            runs::close(pool, &view.run, now)
                .await
                .map_err(storage_error)?;
            if view.end.is_some_and(|end| end.reason == "complete") {
                return super::factory_run_outcome::finish(
                    &self.storage,
                    &self.feed,
                    binding,
                    &prior,
                )
                .await
                .map_err(storage_error)
                .map(|()| PendingStartDisposition::Complete);
            }
            break;
        }
        if !runs::open(pool, &run, now).await.map_err(storage_error)? {
            return Err(StartError::unknown("Duplicate kickoff attempt"));
        }
        noted(
            scarlett_events_rs::record_run_start(
                pool,
                &event_run(&run, record.attempts),
                now,
                None,
            )
            .await,
        );
        self.changed(&record.factory_project_id);
        let turn = self.runtime.turns.dispatch(
            &self.runtime.registry,
            &self.storage,
            (&self.feed, &run.factory_project_id),
            binding,
            &run.kickoff_id,
            message,
        );
        tokio::pin!(turn);
        let (meter, result) = loop {
            tokio::select! {
                result = &mut turn => break result,
                _ = tokio::time::sleep(Duration::from_secs(10)) => {
                    if !runs::heartbeat(pool, &run.kickoff_id, &self.owner, SystemClock::now_ms()).await.map_err(storage_error)? {
                        return Err(StartError::unknown("Kickoff run ownership lost"));
                    }
                }
            }
        };
        let ended = SystemClock::now_ms();
        let reason = if result.is_ok() {
            "complete"
        } else {
            tracing::warn!(kickoff = %run.kickoff_id, "Factory provider turn failed");
            "error"
        };
        if !runs::end(pool, &run.kickoff_id, reason, ended)
            .await
            .map_err(storage_error)?
        {
            return Err(StartError::unknown("Kickoff run ownership lost"));
        }
        runs::close(pool, &run, ended)
            .await
            .map_err(storage_error)?;
        record_end(
            pool,
            &run,
            record.attempts,
            ended,
            metered_end(&meter, result.is_err()),
        )
        .await;
        result.map_err(|error| StartError::failed(FailureCode::RunFailed, error))?;
        super::factory_run_outcome::finish(&self.storage, &self.feed, binding, &run.kickoff_id)
            .await
            .map_err(storage_error)?;
        Ok(PendingStartDisposition::Complete)
    }
}

#[derive(sqlx::FromRow)]
struct Candidate {
    id: String,
    version: String,
    org_id: String,
    factory_project_id: String,
    work_item_id: Option<String>,
    actor: Option<Value>,
    decision: Value,
}

const CANDIDATES: &str = "SELECT id::text, xmin::text AS version, org_id, factory_project_id,
    work_item_id, actor, decision FROM factory_deferred_decisions
    WHERE org_id = 'local'
      AND (NOT $2 OR decision->>'type' = 'transition'
        OR EXISTS (
            SELECT 1 FROM factory_projects p
            WHERE p.org_id = factory_deferred_decisions.org_id
              AND p.id::text = factory_deferred_decisions.factory_project_id
              AND (NULLIF(p.default_model_id,'') IS NOT NULL
                OR NULLIF(p.default_model_pack_id,'') IS NOT NULL
                OR CASE WHEN jsonb_typeof(p.model_packs)='array'
                  THEN jsonb_array_length(p.model_packs)>0 ELSE false END)
        ))
      AND approved_at IS NULL AND ($1::uuid IS NULL OR id > $1::uuid)
      AND ((status IN ('pending', 'retry') AND available_at <= now())
        OR (status = 'leased' AND lease_expires_at <= now()))
      AND (decision->>'type' = 'invokeSkill'
        OR (decision->>'type' = 'transition' AND actor->>'type' NOT IN ('human','agent','system'))
        OR (decision->>'type' = 'sendMessage' AND decision->'untrustedPullRequestEvent' = 'true'::jsonb))
    ORDER BY id LIMIT 32";

const CLAIM_APPROVAL: &str = "UPDATE factory_deferred_decisions
    SET status = 'leased', attempts = attempts + 1, lease_owner = $5,
        lease_expires_at = now() + $6::bigint * interval '1 millisecond',
        last_error = NULL, failure_code = NULL, updated_at = date_trunc('milliseconds', now())
    WHERE id = $1::uuid AND xmin::text = $2 AND approved_at IS NULL
      AND org_id = $3 AND factory_project_id = $4";

async fn run_approvals(
    pool: PgPool,
    feed: std::sync::Arc<Feed>,
    mut stop: watch::Receiver<bool>,
    live: bool,
) -> u64 {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut cursor = None;
    let mut proposed = 0;
    loop {
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return proposed,
            _ = tick.tick() => {}
        }
        match poll(&pool, &feed, &mut cursor, live).await {
            Ok(count) => proposed += count,
            Err(error) => tracing::error!(%error, "Factory approval check failed"),
        }
    }
}

async fn poll(
    pool: &PgPool,
    feed: &Feed,
    cursor: &mut Option<String>,
    live: bool,
) -> Result<u64, sqlx::Error> {
    let rows = sqlx::query_as::<_, Candidate>(CANDIDATES)
        .bind(cursor.as_deref())
        .bind(live)
        .fetch_all(pool)
        .await?;
    *cursor = rows.last().map(|row| row.id.clone());
    let mut count = 0;
    for row in rows {
        match admit(
            pool,
            &row.org_id,
            &row.factory_project_id,
            row.work_item_id.as_deref(),
            row.actor.as_ref(),
            &row.decision,
        )
        .await
        {
            Ok(Admission::Execute) => continue,
            Ok(Admission::NeedsApproval) => {}
            Err(error) => {
                tracing::error!(%error, id = %row.id, "Factory decision admission failed");
                continue;
            }
        }
        let owner = uuid::Uuid::new_v4().to_string();
        let mut tx = pool.begin().await?;
        let claimed = sqlx::query(CLAIM_APPROVAL)
            .bind(&row.id)
            .bind(&row.version)
            .bind(&row.org_id)
            .bind(&row.factory_project_id)
            .bind(&owner)
            .bind(LEASE_MS)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if claimed == 0 {
            continue;
        }
        let lease = LeaseIdentity {
            id: &row.id,
            org_id: &row.org_id,
            factory_project_id: &row.factory_project_id,
            owner_id: &owner,
        };
        if propose_deferred_decision(&mut *tx, lease, SystemClock::now_ms())
            .await?
            .is_some()
        {
            tx.commit().await?;
            feed.touch(&row.factory_project_id);
            count += 1;
        }
    }
    Ok(count)
}

async fn admit(
    pool: &PgPool,
    org: &str,
    project: &str,
    item: Option<&str>,
    actor: Option<&Value>,
    raw: &Value,
) -> Result<Admission, DispatchError> {
    let decision = gate_decision(raw);
    if matches!(
        decision,
        GateDecision::InvokeSkill { .. } | GateDecision::SendMessage
    ) && raw.get("untrustedPullRequestEvent") == Some(&Value::Bool(true))
    {
        return Ok(Admission::NeedsApproval);
    }
    let boards = decision_boards(pool, org, project).await?;
    let actor = gate_actor(actor);
    let target_phase_kind = target_phase_kind(&boards, decision);
    let item = match item {
        Some(work_item_id) => {
            let card = decision_card(pool, org, project, work_item_id).await?;
            let facts = card_rule_facts(&card)?;
            let work_item = work_item_of(&card);
            Some(item_gate(&boards, &card, &work_item, &facts, decision))
        }
        None => None,
    };
    let gate = AdmissionGate {
        decision,
        actor,
        target_phase_kind,
        item,
    };
    Ok(admission(&gate))
}
fn gate_decision(decision: &Value) -> GateDecision<'_> {
    match decision.get("type").and_then(Value::as_str) {
        Some("transition") => GateDecision::Transition {
            board: decision
                .get("board")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            stage: decision
                .get("stage")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        },
        Some("invokeSkill") => GateDecision::InvokeSkill {
            role: decision
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        },
        Some("sendMessage") => GateDecision::SendMessage,
        _ => GateDecision::Other,
    }
}

fn gate_actor(actor: Option<&Value>) -> Actor<'_> {
    match actor
        .and_then(|actor| actor.get("type"))
        .and_then(Value::as_str)
    {
        Some("human") => Actor::Human,
        Some("agent") => Actor::Agent,
        Some("system") => Actor::System,
        Some(other) => Actor::Other(other),
        None => Actor::Absent,
    }
}

fn fbe_decision(decision: GateDecision<'_>) -> Option<PhaseDecision<'_>> {
    match decision {
        GateDecision::Transition { board, stage } => {
            Some(PhaseDecision::Transition { board, stage })
        }
        GateDecision::InvokeSkill { role } => Some(PhaseDecision::InvokeSkill { role }),
        GateDecision::SendMessage | GateDecision::Other => None,
    }
}

fn target_phase_kind<'a>(boards: &'a Boards, decision: GateDecision<'_>) -> Option<&'a str> {
    match decision {
        GateDecision::Transition { board, stage } => {
            boards.get(board).and_then(|board| board.phase_kind(stage))
        }
        GateDecision::InvokeSkill { .. } | GateDecision::SendMessage | GateDecision::Other => None,
    }
}

fn item_gate<'a>(
    boards: &'a Boards,
    card: &Value,
    work_item: &WorkItem,
    facts: &Map<String, Value>,
    decision: GateDecision<'_>,
) -> ItemGate<'a> {
    let factory_authored = card
        .get("metadata")
        .and_then(|metadata| metadata.get("factoryAuthored"))
        == Some(&Value::Bool(true));
    let autonomy_armed = card
        .get("autonomyArmedAt")
        .is_some_and(|value| !value.is_null());
    let reviews_pull_request = has_pull_request(card);
    let pull_request_review_stage = match decision {
        GateDecision::Transition { board, .. } => {
            boards.get(board).and_then(pull_request_review_phase)
        }
        GateDecision::InvokeSkill { .. } | GateDecision::SendMessage | GateDecision::Other => None,
    };
    let starts_in_auto_phase = match fbe_decision(decision) {
        Some(fbe_decision) => {
            starts_in_auto_phase(boards, work_item, fbe_decision, facts, &JsRuleEvaluator)
        }
        None => false,
    };
    ItemGate {
        factory_authored,
        autonomy_armed,
        pull_request_review_stage,
        reviews_pull_request,
        starts_in_auto_phase,
    }
}

async fn decision_boards(pool: &PgPool, org: &str, project: &str) -> Result<Boards, DispatchError> {
    let snapshot = registry_snapshot(pool, org, project).await?;
    let mut boards = Boards::new();
    for stored in snapshot.work.iter().chain(snapshot.stored.iter()) {
        boards.insert(stored.key.clone(), board_of(&stored.definition));
    }
    Ok(boards)
}

fn board_of(definition: &Value) -> Board {
    let mut phases = Map::new();
    if let Some(array) = definition.get("phases").and_then(Value::as_array) {
        for phase in array {
            if let Some(key) = phase.get("key").and_then(Value::as_str) {
                phases.insert(key.to_owned(), phase.clone());
            }
        }
    }
    Board::new(phases)
}

async fn decision_card(
    pool: &PgPool,
    org: &str,
    project: &str,
    work_item_id: &str,
) -> Result<Value, DispatchError> {
    let record = sqlx::query(CARD_SQL)
        .bind(org)
        .bind(project)
        .bind(work_item_id)
        .fetch_optional(pool)
        .await?;
    let Some(record) = record else {
        return Err("work item card is missing".into());
    };
    let board: Value = record.try_get("board")?;
    let work: Value = record.try_get("work")?;
    let sources: Value = record.try_get("sources")?;
    let sources = sources.as_array().ok_or("invalid card sources")?;
    card_wire_for_facts(&board, &work, sources).map_err(Into::into)
}

fn work_item_of(card: &Value) -> WorkItem {
    let stages = card
        .get("stages")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |array| {
            array
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        });
    let stage_history = card
        .get("stageHistory")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |array| {
            array
                .iter()
                .filter_map(|entry| {
                    let stage = entry.get("stage").and_then(Value::as_str)?;
                    let entered_at = entry.get("enteredAt").and_then(Value::as_str)?;
                    Some(StageEntry {
                        stage: stage.to_owned(),
                        entered_at: entered_at.to_owned(),
                        open: entry.get("exitedAt").is_none(),
                    })
                })
                .collect()
        });
    WorkItem {
        board: card.get("board").and_then(Value::as_str).map(str::to_owned),
        stages,
        stage_history,
        metadata: card
            .get("metadata")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metered_end_keeps_usage_and_classes_only_errors() {
        let mut meter = TurnMeter::default();
        assert_eq!(
            metered_end(&meter, false),
            RunEnd {
                outcome: RunOutcome::Complete,
                failure: None,
                model: None,
                usage: None,
            }
        );
        meter.model = Some("openai/gpt-5".to_owned());
        meter.add(&serde_json::json!({"total_tokens": 40, "cost_usd": 0.5}));
        meter.add(&serde_json::json!({"total_tokens": 2, "cost_usd": 0.25}));
        let end = metered_end(&meter, false);
        assert_eq!(end.model, Some("openai/gpt-5"));
        assert_eq!(
            end.usage,
            Some(Usage {
                tokens: Some(42),
                cost_usd: Some(0.75),
            })
        );
        meter.add(&serde_json::json!({"total_tokens": 1, "cost_usd": null}));
        assert_eq!(
            metered_end(&meter, false).usage,
            Some(Usage {
                tokens: Some(43),
                cost_usd: None,
            })
        );
        meter.failure = Some(scarlett_events_rs::FailureClass::EnvFailure);
        assert_eq!(metered_end(&meter, false).failure, None);
        let failed = metered_end(&meter, true);
        assert_eq!(failed.outcome, RunOutcome::Error);
        assert_eq!(failed.failure, meter.failure);
        meter.interrupted = true;
        let stopped = metered_end(&meter, true);
        assert_eq!(stopped.outcome, RunOutcome::Interrupted);
        assert_eq!(stopped.failure, None);
        assert!(stopped.check().is_ok());
    }

    #[tokio::test]
    async fn only_unapproved_decisions_requiring_consent_are_proposed() -> Result<(), DispatchError>
    {
        let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&database.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::query(r#"INSERT INTO factory_deferred_decisions
            (id, org_id, factory_project_id, evaluation_id, idempotency_key, causal_chain,
            decision, status, attempts, available_at, approved_at, created_at, updated_at)
            SELECT gen_random_uuid(), 'local', 'project', 'evaluation', name, '[]',
                jsonb_build_object('type', 'sendMessage', 'untrustedPullRequestEvent', name <> 'ordinary'),
                'pending', 0, now(), CASE WHEN name = 'approved' THEN now() END, now(), now()
            FROM (VALUES ('ordinary'), ('untrusted'), ('approved'), ('held')) cases(name)"#)
            .execute(&pool).await?;
        sqlx::raw_sql(
            "CREATE FUNCTION hold_claim() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN RETURN NULL; END $$;
             CREATE TRIGGER hold_claim BEFORE UPDATE ON factory_deferred_decisions
             FOR EACH ROW WHEN (OLD.idempotency_key = 'held' AND NEW.status = 'leased')
             EXECUTE FUNCTION hold_claim()",
        )
        .execute(&pool)
        .await?;
        let feed = Feed::default();
        assert_eq!(poll(&pool, &feed, &mut None, false).await?, 1);
        assert_eq!(poll(&pool, &feed, &mut None, false).await?, 0);
        let rows: Vec<(String, String, i32)> = sqlx::query_as(
            "SELECT idempotency_key, status, attempts FROM factory_deferred_decisions ORDER BY idempotency_key",
        ).fetch_all(&pool).await?;
        assert_eq!(
            rows,
            [
                ("approved".into(), "pending".into(), 0),
                ("held".into(), "pending".into(), 0),
                ("ordinary".into(), "pending".into(), 0),
                ("untrusted".into(), "proposed".into(), 0),
            ]
        );
        Ok(())
    }
}
