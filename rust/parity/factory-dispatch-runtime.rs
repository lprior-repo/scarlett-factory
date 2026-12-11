use std::sync::Arc;
use std::time::Duration;

use mastra_contracts::factory_dispatch_errors::FailureCode;
use mastra_contracts::factory_dispatch_policy::DispatchLimits;
use mastra_contracts::factory_dispatch_settle::AttemptError;
use mastra_pg::factory_dispatch_admission::{
    Actor, AdmissionGate, GateDecision, ItemGate, admission,
};
use mastra_pg::factory_dispatch_leases::DeferredDecisionRow;
use mastra_pg::factory_dispatch_settle::{Admission, DecisionEffects};
use mastra_pg::factory_open_runs::{FactoryOpenRun, end as end_open_run, open as open_run};
use serde_json::{Map, Value};
use sqlx::PgPool;
use sqlx::Row;
use tokio::sync::watch;
use uuid::Uuid;

use factory_board_engine::attach_linked::pull_request_review_phase;
use factory_board_engine::board::{Board, Boards};
use factory_board_engine::card_facts::card_rule_facts;
use factory_board_engine::factory_contract::has_pull_request;
use factory_board_engine::phase_automation::{
    Decision as PhaseDecision, StageEntry, WorkItem, starts_in_auto_phase,
};
use factory_board_engine::rule_group::JsRuleEvaluator;
use factory_dispatcher::dispatcher::Dispatcher;
use factory_dispatcher::effects::SystemClock;
use factory_dispatcher::serve::{Serve, serve};
use factory_dispatcher::slots::SlotsLedger;
use factory_feed::feed::touch_feed;
use factory_feed::memory_broker::MemoryBroker;
use factory_feed::topic::Scope;
use factory_run_start::StartError;
use factory_run_start::pending_start::{RunEffects, RunEndFailure, RunStart};
use factory_run_start::session::{
    AutoApproving, KickoffSignal, Owner, RunBinding, RunHost, SendError, SessionContext,
    SessionSource, SignalAccepted, WatchEvent,
};

use super::factory_intake_registry::registry_snapshot;
use super::factory_intake_sample::{CARD_SQL, card_wire_for_facts};

const PENDING_TIMEOUT_MS: u64 = 21_600_000;

pub(crate) async fn run(
    pool: PgPool,
    ledger: SlotsLedger,
    limits: DispatchLimits,
    mut shutdown: watch::Receiver<bool>,
) -> u64 {
    let owner = format!("factory-dispatcher:{}", Uuid::new_v4());
    let mut dispatcher = Dispatcher::with_ledger(owner.clone(), pool.clone(), limits, ledger);
    let broker = Arc::new(MemoryBroker::new());
    let wake = Arc::new(tokio::sync::Notify::new());
    let mut decision_effects = PgDecisionEffects {
        pool: pool.clone(),
        broker: Arc::clone(&broker),
    };
    let mut pending_effects = PgRunEffects { pool: pool.clone() };
    let mut pending_sessions = AppSessionSource;
    let context = Serve {
        dispatcher: &mut dispatcher,
        broker: &*broker,
        origin: &owner,
        wake,
        shutdown: &mut shutdown,
        decision_effects: &mut decision_effects,
        pending_effects: &mut pending_effects,
        pending_sessions: &mut pending_sessions,
        pending_store_owner: owner.clone(),
        pending_timeout_ms: PENDING_TIMEOUT_MS,
    };
    serve(context).await
}

#[derive(Clone)]
struct PgDecisionEffects {
    pool: PgPool,
    broker: Arc<MemoryBroker>,
}

impl DecisionEffects for PgDecisionEffects {
    async fn admit(&self, row: &DeferredDecisionRow) -> Result<Admission, AttemptError> {
        let boards = decision_boards(&self.pool, row).await?;
        let decision = gate_decision(row);
        let actor = gate_actor(row);
        let target_phase_kind = target_phase_kind(&boards, decision);
        let item = match &row.work_item_id {
            Some(work_item_id) => {
                let card = decision_card(&self.pool, row, work_item_id).await?;
                let facts = card_rule_facts(&card)
                    .map_err(|error| AttemptError::plain(error.to_string()))?;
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

    async fn prepare(&self, _row: &DeferredDecisionRow) -> Result<(), AttemptError> {
        Ok(())
    }

    async fn execute(
        &self,
        row: &DeferredDecisionRow,
        _cycle_now_ms: i64,
    ) -> Result<(), AttemptError> {
        let scope = Scope {
            org_id: row.org_id.clone(),
            factory_project_id: row.factory_project_id.clone(),
        };
        let _ = touch_feed(&*self.broker, &scope);
        Ok(())
    }
}

#[derive(Clone)]
struct PgRunEffects {
    pool: PgPool,
}

impl RunEffects for PgRunEffects {
    async fn record_run_start<H: RunHost>(
        &mut self,
        _host: &mut H,
        start: &RunStart<'_>,
    ) -> Result<(), StartError> {
        let binding = start.binding;
        let branch = binding_branch(&self.pool, &binding.run.id, &binding.run.resource_id).await;
        let run = FactoryOpenRun {
            kickoff_id: start.kickoff_id.clone(),
            binding_id: binding.run.id.clone(),
            role: binding.role.clone(),
            started_by: start.started_by.to_owned(),
            org_id: binding.org_id.clone(),
            factory_project_id: binding.factory_project_id.clone(),
            work_item_id: binding.work_item_id.clone(),
            work_item_name: binding.title.clone(),
            session_id: binding.run.session_id.clone(),
            thread_id: binding.run.thread_id.clone(),
            branch,
            owner_id: None,
            heartbeat_at: None,
            started_at: Some(SystemClock::now_ms()),
        };
        let now_ms = SystemClock::now_ms();
        open_run(&self.pool, &run, now_ms)
            .await
            .map(|_| ())
            .map_err(|error| StartError::unknown(error.to_string()))
    }

    fn report_run_end(&mut self, failure: RunEndFailure) {
        let pool = self.pool.clone();
        let binding_id = failure.binding.run.id.clone();
        let reason = failure.reason;
        let ended_at = failure.since_ms;
        tokio::spawn(async move {
            let kickoff_id: Option<String> = sqlx::query_scalar(
                "SELECT \"kickoff_id\" FROM \"factory_open_runs\" \
                 WHERE \"binding_id\" = $1 AND \"ended_at\" IS NULL \
                 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(&binding_id)
            .fetch_optional(&pool)
            .await
            .ok()
            .flatten();
            if let Some(kickoff_id) = kickoff_id {
                let _ = end_open_run(&pool, &kickoff_id, &reason, ended_at).await;
            }
        });
    }
}

#[derive(Clone)]
struct AppSessionSource;

impl SessionSource for AppSessionSource {
    type Session = LiveRunHost;

    async fn prime_credentials(&mut self, _owner: &Owner) -> Result<(), StartError> {
        Ok(())
    }

    async fn require_session(
        &mut self,
        _binding: &RunBinding,
        _owner: &Owner,
    ) -> Result<LiveRunHost, StartError> {
        Err(StartError::failed(
            FailureCode::SessionUnavailable,
            "no live Factory session is registered for this binding",
        ))
    }
}

#[derive(Clone)]
struct LiveRunHost;

impl RunHost for LiveRunHost {
    fn now_ms(&self) -> i64 {
        SystemClock::now_ms()
    }

    fn session_context(&self) -> SessionContext {
        SessionContext::default()
    }

    async fn next_event(&mut self, within_ms: u64) -> Option<WatchEvent> {
        tokio::time::sleep(Duration::from_millis(within_ms.min(1_000))).await;
        None
    }

    fn run_still_active(&self) -> bool {
        false
    }

    async fn clear_stop_request(&mut self) -> Result<(), StartError> {
        Ok(())
    }

    async fn send_notification(
        &mut self,
        _signal: &KickoffSignal,
    ) -> Result<Option<SignalAccepted>, SendError> {
        Ok(None)
    }

    async fn consume_wake_output(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn stop_requested(&mut self) -> bool {
        false
    }

    async fn respond_approved(
        &mut self,
        _tool_call_id: &str,
        _request_context: &Value,
    ) -> Result<(), StartError> {
        Ok(())
    }

    fn auto_approving(&mut self, _change: AutoApproving) {}

    fn abort(&mut self) {}

    async fn sleep_ms(&mut self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
}

fn gate_decision(row: &DeferredDecisionRow) -> GateDecision<'_> {
    let decision = &row.decision;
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

fn gate_actor(row: &DeferredDecisionRow) -> Actor<'_> {
    match row
        .actor
        .as_ref()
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

async fn decision_boards(pool: &PgPool, row: &DeferredDecisionRow) -> Result<Boards, AttemptError> {
    let snapshot = registry_snapshot(pool, &row.org_id, &row.factory_project_id)
        .await
        .map_err(|error| AttemptError::plain(error.to_string()))?;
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
    row: &DeferredDecisionRow,
    work_item_id: &str,
) -> Result<Value, AttemptError> {
    let record = sqlx::query(CARD_SQL)
        .bind(&row.org_id)
        .bind(&row.factory_project_id)
        .bind(work_item_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| AttemptError::plain(error.to_string()))?;
    let Some(record) = record else {
        return Err(AttemptError::plain("work item card is missing"));
    };
    let board: Value = record
        .try_get("board")
        .map_err(|error| AttemptError::plain(error.to_string()))?;
    let work: Value = record
        .try_get("work")
        .map_err(|error| AttemptError::plain(error.to_string()))?;
    let sources: Value = record
        .try_get("sources")
        .map_err(|error| AttemptError::plain(error.to_string()))?;
    let sources = sources.as_array().cloned().unwrap_or_default();
    card_wire_for_facts(&board, &work, &sources)
        .map_err(|error| AttemptError::plain(error.to_string()))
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

async fn binding_branch(pool: &PgPool, binding_id: &str, resource_id: &str) -> String {
    sqlx::query_scalar::<_, String>("SELECT branch FROM factory_run_bindings WHERE id = $1::uuid")
        .bind(binding_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| resource_id.to_owned())
}
