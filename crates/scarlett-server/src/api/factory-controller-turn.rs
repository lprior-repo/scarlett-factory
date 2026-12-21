use std::collections::HashMap;
use std::ffi::OsStr;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_core::contracts::model_selection::CredentialScope;
use scarlett_core::failure::FailureClass;
use scarlett_runtime::fleet_config::{FleetConfig, FleetLaneConfig, FleetRoute};
use scarlett_runtime::fleet_identity::FleetJobConfig;
use scarlett_runtime::fleet_pressure::{PressureMonitor, PressureSnapshot};
use scarlett_runtime::fleet_turn_lease::{
    ProviderOutcome, ReservedTurn, ReserveTurnOutcome, TurnExecution,
    TurnLeaseError, execute_reserved_turn, release_reserved_turn, retry_at_ms, reserve_turn,
};
use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
use scarlett_runtime::pg::controller_turn_messages::TurnScope;
use scarlett_runtime::pg::fleet::{DEFAULT_LEASE_MS, ReserveRequest};
use scarlett_runtime::providers::{CompletedUsage, RigChatProvider};
use scarlett_runtime::sandbox::AllowedRoots;
use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::approval_park::{ApprovalHub, Field, GateScope, ParkingApprovalGate};
use scarlett_runtime::turn::controller_turn::{
    Clock, IdSource, RowSink, ToolRunner, TurnConfig, TurnDeps, send_role_streaming, send_streaming,
};
use scarlett_runtime::turn::role_config::{AgentRole, RoleModelConfig};
use scarlett_runtime::turn::sandbox_tool_runner::{
    CancelHandle, RUN_CARGO_CHECK, RUN_CARGO_TEST, SandboxToolRunner,
};
use scarlett_runtime::turn::thread_history::ThreadHistory;
use scarlett_runtime::turn::turn_wire::WireKind;
use scarlett_runtime::turn_pg::{PgTurnRowSink, TurnStoreScope, history::load_prompt_history};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::runtime::Handle;
use tokio::time::{Duration, timeout};

use super::lifecycle::{CreateError, Registry, resume_session};
use super::stream;
use super::{ProjectReads, controller_not_found, native_json, session_not_started};
use crate::units::factory_model_credential_reads::{
    CredentialReadError, missing_key, provider_key,
};
use crate::units::factory_model_projection::get_auth_provider_id;
use crate::units::factory_session_model_policy::{self as policy, Address};
use crate::units::factory_turn_repository::{self as repository, Repository};
use crate::units::{Feed, factory_run_outcome, factory_turn_checkout, hono_decode_component};

struct Dispatch<'a> {
    feed: &'a Arc<Feed>,
    fleet_plan: Option<FleetDispatchPlan>,
    project: &'a str,
    role: Option<AgentRole>,
    binding: &'a scarlett_runtime::run_start::session::RunBinding,
    claim: factory_run_outcome::OutcomeClaim,
    meter: Arc<Mutex<TurnMeter>>,
}

#[derive(Clone, Debug)]
pub(in crate::units) struct FleetDispatchPlan {
    lane: FleetLaneConfig,
    route: FleetRoute,
}

impl FleetDispatchPlan {
    pub(in crate::units) fn route_identity(
        &self,
    ) -> &scarlett_runtime::fleet_identity::ProviderIdentity {
        self.route.identity()
    }
}

fn current_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| i64::try_from(duration.as_millis()).map_or(i64::MAX, |millis| millis))
}

#[derive(Debug, thiserror::Error)]
pub(in crate::units) enum FleetPreflightError {
    #[error("configured fleet project has no route for the raw Factory role")]
    MissingRoute,
    #[error("configured fleet provider identity is unsupported")]
    UnsupportedIdentity,
    #[error("fleet resource pressure is not ready")]
    PressureDeferred { available_at_ms: i64 },
    #[error("fleet provider identity could not be resolved")]
    IdentityUnavailable,
}

#[derive(Debug)]
pub(in crate::units) enum TurnDisposition {
    Complete,
    Failed(String),
    Cancelled,
    Unknown(String),
    Deferred { available_at_ms: i64 },
}

pub(in crate::units) enum FleetAdmission {
    Unconfigured,
    Deferred { available_at_ms: i64 },
    Reserved { plan: FleetDispatchPlan, turn: ReservedTurn },
}

#[derive(Debug, thiserror::Error)]
pub(in crate::units) enum FleetAdmissionFailure {
    #[error("fleet preflight failed")]
    Preflight(#[source] FleetPreflightError),
    #[error("fleet ledger admission failed")]
    Ledger(#[source] TurnLeaseError),
}

pub(in crate::units) type FleetKickoff<E = FleetPrepareError> = Box<
    dyn FnOnce(
            scarlett_runtime::fleet_workspace::WorkspaceFence,
            scarlett_runtime::fleet_turn_lease::TurnPreparationContext,
        ) -> std::pin::Pin<
            Box<
                dyn Future<
                        Output = Result<scarlett_runtime::fleet_workspace::WorkspaceFence, E>,
                    > + Send,
            >,
        > + Send,
>;

#[derive(Debug)]
pub(in crate::units) enum FleetPrepareError {
    Workspace(scarlett_runtime::fleet_workspace::WorkspaceError),
    Kickoff(super::super::factory_dispatch_runtime::kickoff_settlement::Error),
    Ledger(TurnLeaseError),
    Provider(TurnDisposition),
    Setup(TurnStartError),
}


#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::units) struct TurnMeter {
    pub(in crate::units) model: Option<String>,
    pub(in crate::units) failure: Option<FailureClass>,
    pub(in crate::units) interrupted: bool,
    steps: u64,
    tokens: Option<u64>,
    cost: Option<f64>,
    unpriced: bool,
    completions: Vec<CompletedUsage>,
    completion_overflow: bool,
}

impl TurnMeter {
    fn record_completion(&mut self, usage: CompletedUsage) {
        if self.completion_overflow() {
            return;
        }
        if self.completions().len() < MAX_METERED_COMPLETIONS {
            self.completions.push(usage);
        } else {
            self.completion_overflow = true;
        }
    }

    pub(in crate::units) fn completions(&self) -> &[CompletedUsage] {
        &self.completions
    }

    pub(in crate::units) fn completion_overflow(&self) -> bool {
        self.completion_overflow
    }

    pub(in crate::units) fn add(&mut self, usage: &Value) {
        self.steps += 1;
        if let Some(tokens) = usage["total_tokens"].as_u64() {
            self.tokens = Some(self.tokens.unwrap_or(0).saturating_add(tokens));
        }
        match usage["cost_usd"]
            .as_f64()
            .filter(|cost| cost.is_finite() && *cost >= 0.0)
        {
            Some(cost) => self.cost = Some(self.cost.unwrap_or(0.0) + cost),
            None => self.unpriced = true,
        }
    }

    pub(in crate::units) fn tokens(&self) -> Option<u64> {
        self.tokens
    }

    pub(in crate::units) fn cost_usd(&self) -> Option<f64> {
        self.cost.filter(|_| !self.unpriced && self.steps > 0)
    }
}

fn metered(meter: Option<&Arc<Mutex<TurnMeter>>>, change: impl FnOnce(&mut TurnMeter)) {
    if let Some(mut meter) = meter.and_then(|meter| meter.lock().ok()) {
        change(&mut meter);
    }
}

const MAX_STEPS: usize = 12;
const MAX_METERED_COMPLETIONS: usize = MAX_STEPS;
const TURN_TIMEOUT: Duration = Duration::from_secs(600);

use crate::units::factory_mastra_api_agent_generate::{
    RESERVED_QUEUE_THREAD_ERROR, queue_reserved,
};

#[derive(Default)]
struct TurnTerminal(Mutex<bool>);

impl TurnTerminal {
    fn publish(&self, terminal: bool, publish: impl FnOnce()) {
        let mut sent = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*sent {
            *sent = terminal;
            publish();
        }
    }

    fn publish_after_terminal(&self, publish: impl FnOnce()) {
        let sent = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *sent {
            publish();
        }
    }
}

#[derive(Default)]
struct SavedError(Mutex<Option<String>>);

impl SavedError {
    fn record(&self, id: String) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(id);
    }

    fn take(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

struct TurnRowSink<S, N> {
    inner: S,
    notify: N,
    saved_error: Arc<SavedError>,
}

impl<S: RowSink, N: FnMut()> RowSink for TurnRowSink<S, N> {
    fn save(&mut self, rows: &[Value]) -> Result<(), FactoryError> {
        self.inner.save(rows)?;
        if let Some(id) = rows.iter().rev().find_map(persisted_error_id) {
            self.saved_error.record(id.to_owned());
        }
        (self.notify)();
        Ok(())
    }
}

fn persisted_error_id(row: &Value) -> Option<&str> {
    let is_error = row["role"] == "assistant"
        && row["content"]["parts"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|part| part["type"] == "error"));
    if is_error { row["id"].as_str() } else { None }
}

fn attach_persisted_error(event: &mut Value, saved_error: &SavedError) {
    if event["type"] == "agent_end"
        && event["reason"] == "error"
        && let Some(id) = saved_error.take()
    {
        event["persistedErrorMessageId"] = json!(id);
    }
}

pub struct TurnRuntime {
    pool: PgPool,
    fleet_config: Option<Arc<FleetConfig>>,
    pressure_monitors: Arc<Mutex<HashMap<String, PressureMonitor>>>,
    provider_url: String,
    api_key: String,
    model: String,
    instructions: String,
    sandbox: Option<AllowedRoots>,
    live_runs: Arc<LiveRunRegistry>,
}

impl TurnRuntime {
    pub(in crate::units) fn from_env(
        pool: PgPool,
        live_runs: Arc<LiveRunRegistry>,
        fleet_config: Option<Arc<FleetConfig>>,
    ) -> Self {
        let provider_url = std::env::var("SCARLETT_TURN_PROVIDER_URL")
            .map(|url| url.trim().trim_end_matches('/').to_owned())
            .unwrap_or_default();
        let api_key = std::env::var("SCARLETT_TURN_PROVIDER_KEY").unwrap_or_default();
        let model = std::env::var("SCARLETT_TURN_MODEL").unwrap_or_default();
        let instructions = std::env::var("SCARLETT_TURN_INSTRUCTIONS").unwrap_or_default();
        let sandbox = match (
            std::env::var("SCARLETT_SANDBOX_WORKTREE"),
            std::env::var("SCARLETT_SANDBOX_TEMP"),
        ) {
            (Ok(worktree), Ok(temp)) if !worktree.is_empty() && !temp.is_empty() => {
                Some(AllowedRoots {
                    worktree: PathBuf::from(worktree),
                    temp: PathBuf::from(temp),
                })
            }
            _ => None,
        };
        Self {
            pool,
            fleet_config,
            pressure_monitors: Arc::new(Mutex::new(HashMap::new())),
            provider_url,
            api_key,
            model,
            instructions,
            sandbox,
            live_runs,
        }
    }

    pub(in crate::units) fn enabled(&self) -> bool {
        !self.provider_url.is_empty() && !self.model.is_empty()
    }

    pub(in crate::units) fn fleet_preflight(
        &self,
        run: &scarlett_runtime::pg::factory_open_runs::FactoryOpenRun,
        snapshot: &PressureSnapshot,
    ) -> Result<Option<FleetDispatchPlan>, FleetPreflightError> {
        let Some(config) = &self.fleet_config else {
            return Ok(None);
        };
        let route = match config.configured_route_for_role(&run.factory_project_id, &run.role) {
            Ok(Some(route)) => route,
            Ok(None) => {
                if config.lane(&run.factory_project_id).is_some() {
                    return Err(FleetPreflightError::MissingRoute);
                }
                return Ok(None);
            }
            Err(_) => return Err(FleetPreflightError::MissingRoute),
        };
        let lane = config.lane(&run.factory_project_id).ok_or(FleetPreflightError::MissingRoute)?;
        if !snapshot.is_ready()
            || snapshot.budget.memory_bytes < route.resources().memory_bytes
            || snapshot.budget.disk_bytes < route.resources().disk_bytes
        {
            return Err(FleetPreflightError::PressureDeferred {
                available_at_ms: retry_at_ms(current_time_ms()),
            });
        }
        let job = FleetJobConfig::from_identity(route.identity());
        if job
            .verify_runtime_identity(
                route.identity().provider(),
                route.identity().model(),
                route.identity().effort(),
            )
            .is_err()
        {
            return Err(FleetPreflightError::UnsupportedIdentity);
        }
        Ok(Some(FleetDispatchPlan {
            lane: lane.clone(),
            route: route.clone(),
        }))
    }

    fn pressure_snapshot(
        &self,
        lane: &FleetLaneConfig,
    ) -> Result<PressureSnapshot, FleetPreflightError> {
        let monitor = {
            let mut monitors = self.pressure_monitors.lock().map_err(|_| {
                FleetPreflightError::PressureDeferred {
                    available_at_ms: retry_at_ms(current_time_ms()),
                }
            })?;
            if let Some(monitor) = monitors.get(lane.key()) {
                monitor.clone()
            } else {
                let monitor = PressureMonitor::new(lane.pressure_config().map_err(|_| {
                    FleetPreflightError::PressureDeferred {
                        available_at_ms: retry_at_ms(current_time_ms()),
                    }
                })?).map_err(|_| FleetPreflightError::PressureDeferred {
                    available_at_ms: retry_at_ms(current_time_ms()),
                })?;
                monitors.insert(lane.key().to_owned(), monitor.clone());
                monitor
            }
        };
        Ok(monitor.snapshot(std::time::Instant::now()))
    }

    pub(in crate::units) fn fleet_preflight_live(
        &self,
        run: &scarlett_runtime::pg::factory_open_runs::FactoryOpenRun,
    ) -> Result<Option<FleetDispatchPlan>, FleetPreflightError> {
        let Some(config) = &self.fleet_config else {
            return Ok(None);
        };
        let lane = config.lane(&run.factory_project_id);
        let Some(lane) = lane else { return Ok(None); };
        let snapshot = self.pressure_snapshot(lane)?;
        self.fleet_preflight(run, &snapshot)
    }

    pub(in crate::units) async fn reserve_fleet_turn(
        &self,
        run: &scarlett_runtime::pg::factory_open_runs::FactoryOpenRun,
        kickoff_id: &str,
        work_item_id: &str,
    ) -> Result<FleetAdmission, FleetAdmissionFailure> {
        let Some(plan) = self.fleet_preflight_live(run).map_err(FleetAdmissionFailure::Preflight)? else {
            return Ok(FleetAdmission::Unconfigured);
        };
        let identity = plan.route_identity();
        let request = ReserveRequest {
            reservation_id: kickoff_id,
            work_id: work_item_id,
            owner_id: plan.lane.owner_id(),
            repo_id: plan.lane.repo_id(),
            role: &run.role,
            provider: identity.provider(),
            model: identity.model(),
            effort: identity.effort(),
            model_tier: identity.model_tier(),
            resources: plan.route.resources(),
            reserved_slots: plan.route.resources().builds,
            lease_ms: DEFAULT_LEASE_MS,
        };
        match reserve_turn(&self.pool, "public", request)
            .await
            .map_err(FleetAdmissionFailure::Ledger)?
        {
            ReserveTurnOutcome::Granted(turn) => Ok(FleetAdmission::Reserved { plan, turn }),
            ReserveTurnOutcome::Waiting { available_at_ms } => {
                Ok(FleetAdmission::Deferred { available_at_ms })
            }
            ReserveTurnOutcome::Rejected(reason) => Err(FleetAdmissionFailure::Ledger(TurnLeaseError::Rejected(reason))),
        }
    }
    pub(in crate::units) async fn project_has_model_configuration(
        &self,
        storage: &ProjectReads,
        project_id: &str,
    ) -> Result<bool, sqlx::Error> {
        if self.enabled() {
            return Ok(true);
        }
        sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM factory_projects
                WHERE org_id='local' AND id=$1::uuid
                  AND (NULLIF(default_model_id,'') IS NOT NULL
                    OR NULLIF(default_model_pack_id,'') IS NOT NULL
                    OR CASE WHEN jsonb_typeof(model_packs)='array'
                      THEN jsonb_array_length(model_packs)>0 ELSE false END)
            )",
        )
        .bind(project_id)
        .fetch_one(&storage.pool)
        .await
    }

    pub(super) async fn ready_for_session(
        &self,
        registry: &Registry,
        storage: &ProjectReads,
        session_id: &str,
    ) -> Result<bool, TurnReadinessError> {
        let session_id = hono_decode_component(session_id);
        let session_id = session_id.as_ref();
        let binding = {
            let mut sessions = registry.shard(session_id).lock().await;
            match resume_session(&mut sessions, storage, session_id).await {
                Ok(Some(session)) => {
                    if queue_reserved(&session.thread) {
                        return Err(TurnReadinessError::ThreadReserved);
                    }
                    (session.resource.clone(), session.thread.clone())
                }
                Ok(None) | Err(CreateError::Denied) => return Ok(false),
                Err(CreateError::Policy(_)) => {
                    return Err(TurnReadinessError::ModelUnavailable);
                }
                Err(_) => {
                    return Err(TurnReadinessError::Internal);
                }
            }
        };
        self.turn_model(
            storage,
            Address {
                resource: &binding.0,
                thread: &binding.1,
                session: session_id,
            },
            None,
        )
        .await
        .map(|_| true)
        .map_err(readiness_error)
    }

    pub(in crate::units) async fn ready_for_binding(
        &self,
        registry: &Registry,
        storage: &ProjectReads,
        binding: &scarlett_runtime::run_start::session::RunBinding,
        fleet_run: Option<&scarlett_runtime::pg::factory_open_runs::FactoryOpenRun>,
    ) -> Result<(), TurnReadinessError> {
        let session_id = hono_decode_component(&binding.session_id);
        if queue_reserved(&binding.thread_id) {
            return Err(TurnReadinessError::ThreadReserved);
        }
        let mut sessions = registry.shard(session_id.as_ref()).lock().await;
        let session = match resume_session(&mut sessions, storage, session_id.as_ref()).await {
            Ok(Some(session)) => session,
            Ok(None) | Err(CreateError::Denied) => {
                return Err(TurnReadinessError::SessionUnavailable);
            }
            Err(CreateError::Policy(_)) => return Err(TurnReadinessError::ModelUnavailable),
            Err(_) => return Err(TurnReadinessError::Internal),
        };
        if queue_reserved(&session.thread) {
            return Err(TurnReadinessError::ThreadReserved);
        }
        if session.thread != binding.thread_id || session.resource != binding.resource_id {
            return Err(TurnReadinessError::SessionUnavailable);
        }
        let route = match fleet_run {
            Some(run) => match self.fleet_config.as_ref() {
                Some(config) if config.lane(&run.factory_project_id).is_some() => Some(
                    config
                        .configured_route_for_role(&run.factory_project_id, &run.role)
                        .map_err(|_| TurnReadinessError::MissingFleetRoute)?
                        .ok_or(TurnReadinessError::MissingFleetRoute)?
                        .clone(),
                ),
                _ => None,
            },
            None => None,
        };
        self.turn_model(
            storage,
            Address {
                resource: &session.resource,
                thread: &session.thread,
                session: session_id.as_ref(),
            },
            route.as_ref(),
        )
        .await
        .map(|_| ())
        .map_err(readiness_error)
    }

    pub(in crate::units) fn title_provider(&self) -> Option<(&str, &str, &str)> {
        self.enabled()
            .then_some((&self.provider_url, &self.api_key, &self.model))
    }

    pub(in crate::units) async fn dispatch(
        &self,
        registry: &Registry,
        storage: &ProjectReads,
        feed: (
            &Arc<Feed>,
            &scarlett_runtime::pg::factory_open_runs::FactoryOpenRun,
        ),
        binding: &scarlett_runtime::run_start::session::RunBinding,
        claim: factory_run_outcome::OutcomeClaim,
        text: &str,
        admission: FleetAdmission,
        kickoff: Option<FleetKickoff<FleetPrepareError>>,
    ) -> Result<(TurnMeter, TurnDisposition), FleetPrepareError> {
        let (fleet_plan, reserved) = match admission {
            FleetAdmission::Unconfigured => (None, None),
            FleetAdmission::Deferred { available_at_ms } => {
                return Ok((TurnMeter::default(), TurnDisposition::Deferred { available_at_ms }));
            }
            FleetAdmission::Reserved { plan, turn } => (Some(plan), Some(turn)),
        };
        if reserved.is_some() != kickoff.is_some() {
            return Err(FleetPrepareError::Ledger(TurnLeaseError::SupervisorFailed));
        }
        let run_id = claim.run_id();
        let meter = Arc::new(Mutex::new(TurnMeter::default()));
        let dispatch = Dispatch {
            feed: feed.0,
            project: &feed.1.factory_project_id,
            fleet_plan: fleet_plan.clone(),
            role: AgentRole::from_binding(&feed.1.role),
            binding,
            claim,
            meter: Arc::clone(&meter),
        };
        let turn = match self
            .start(
                registry,
                storage,
                &binding.session_id,
                Some(binding.thread_id.as_str()),
                Some(dispatch),
                &run_id,
                text,
            )
            .await
        {
            Ok(turn) => turn,
            Err(error) => {
                if let Some(reserved) = reserved {
                    release_reserved_turn(&self.pool, "public", reserved)
                        .await
                        .map_err(FleetPrepareError::Ledger)?;
                    return Err(FleetPrepareError::Setup(error));
                }
                if error.environment() {
                    metered(Some(&meter), |meter| {
                        meter.failure = Some(FailureClass::EnvFailure);
                    });
                }
                let result = TurnDisposition::Failed(error.to_string());
                let meter = meter.lock().map(|meter| meter.clone()).unwrap_or_default();
                return Ok((meter, result));
            }
        };
        let result = match (reserved, fleet_plan, kickoff) {
            (Some(reserved), Some(plan), Some(kickoff)) => {
                let workspace_owner = plan.lane.owner_id().to_owned();
                let scopes = self.fleet_config.as_ref().map(|config| config.workspace_scopes().clone());
                let checkout = plan.lane.checkout().to_path_buf();
                let workspace_prepare = move |context: scarlett_runtime::fleet_turn_lease::TurnPreparationContext| {
                    let scopes = scopes.clone();
                    let checkout = checkout.clone();
                    async move {
                        let scopes = scopes.ok_or_else(|| FleetPrepareError::Ledger(TurnLeaseError::SupervisorFailed))?;
                        scopes.fence_for_reservation(
                            &context.reservation.fence.repo_id,
                            &context.workspace_owner_id,
                            &checkout,
                            &context.reservation.fence,
                        ).map_err(FleetPrepareError::Workspace)
                    }
                };
                let execution = execute_reserved_turn(
                    &self.pool,
                    "public",
                    reserved,
                    &workspace_owner,
                    feed.1.owner_id.as_deref().unwrap_or(&feed.1.kickoff_id),
                    &feed.1.kickoff_id,
                    workspace_prepare,
                    move |fence, context| kickoff(fence, context),
                    move |fence, mut cancel| async move {
                        let _fence = fence;
                        let mut turn = Box::pin(turn);
                        tokio::select! {
                            biased;
                            result = &mut turn => match result {
                                TurnDisposition::Unknown(reason) => ProviderOutcome::Uncertain(FleetPrepareError::Provider(TurnDisposition::Unknown(reason))),
                                TurnDisposition::Cancelled => ProviderOutcome::Cancelled,
                                TurnDisposition::Failed(_) => ProviderOutcome::Failed(FleetPrepareError::Provider(result)),
                                disposition => ProviderOutcome::Succeeded(disposition),
                            },
                            changed = cancel.changed() => {
                                if changed.is_err() || *cancel.borrow() {
                                    ProviderOutcome::Cancelled
                                } else {
                                    ProviderOutcome::Uncertain(FleetPrepareError::Ledger(TurnLeaseError::SupervisorFailed))
                                }
                            }
                        }
                    },
                ).await.map_err(FleetPrepareError::Ledger)?;
                match execution {
                    TurnExecution::Deferred { available_at_ms } => TurnDisposition::Deferred { available_at_ms },
                    TurnExecution::PreparationFailed { error } => return Err(error),
                    TurnExecution::KickoffFailed { error, .. } => return Err(error),
                    TurnExecution::Completed { output, .. } => output,
                    TurnExecution::Failed { error, .. } => match error {
                        FleetPrepareError::Provider(disposition) => disposition,
                        other => return Err(other),
                    },
                    TurnExecution::Cancelled { .. } => TurnDisposition::Cancelled,
                    TurnExecution::Charged { error, reason } => TurnDisposition::Unknown(format!("fleet turn charge uncertain ({reason:?}): {error:?}")),
                }
            }
            (None, None, None) => turn.await,
            _ => return Err(FleetPrepareError::Ledger(TurnLeaseError::SupervisorFailed)),
        };
        let meter = meter.lock().map(|meter| meter.clone()).unwrap_or_default();
        Ok((meter, result))
    }

    async fn turn_model(
        &self,
        storage: &ProjectReads,
        address: Address<'_>,
        fleet_route: Option<&FleetRoute>,
    ) -> Result<
        (
            String,
            String,
            RigChatProvider,
            Option<super::super::factory_custom_providers::TurnErrorRedactor>,
            bool,
        ),
        TurnStartError,
    > {
        let metadata = sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT metadata FROM mastra_threads WHERE id=$1 AND "resourceId"=$2"#,
        )
        .bind(address.thread)
        .bind(address.resource)
        .fetch_optional(&storage.pool)
        .await?
        .ok_or(TurnStartError::MissingSession)?
        .unwrap_or(Value::Null);
        if let Some(route) = fleet_route {
            let identity = route.identity();
            if identity.model_tier() == scarlett_core::fleet::ModelTier::SolLow {
                let base = std::env::var("SCARLETT_SOL_PROVIDER_URL")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or(TurnStartError::ModelUnavailable)?;
                let key = std::env::var("SCARLETT_SOL_PROVIDER_KEY")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or(TurnStartError::CredentialUnavailable(missing_key(None, identity.provider(), identity.model())))?;
                let client = RigChatProvider::dedicated_responses_low(&base, &key)?;
                return Ok((identity.provider().to_owned(), identity.model().to_owned(), client, None, false));
            }
            if identity.provider() == "ai-deals" {
                let base = std::env::var("SCARLETT_TURN_PROVIDER_URL")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or(TurnStartError::ModelUnavailable)?;
                let key = std::env::var("SCARLETT_TURN_PROVIDER_KEY")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or(TurnStartError::CredentialUnavailable(missing_key(None, identity.provider(), identity.model())))?;
                let client = RigChatProvider::new(&base, &key)?;
                return Ok((identity.provider().to_owned(), identity.model().to_owned(), client, None, false));
            }
            let custom = super::super::factory_custom_providers::turn_provider(
                storage,
                identity.provider(),
                None,
            )
            .await
            .map_err(|error| match error {
                super::super::factory_custom_providers::TurnProviderError::Storage(error) => TurnStartError::Storage(error),
                _ => TurnStartError::ModelUnavailable,
            })?;
            let provider_redactor = custom.redactor.clone();
            let stream_redactor = custom.redactor.clone();
            let client = RigChatProvider::custom_with_error_redactor(
                &custom.url,
                custom.headers,
                Arc::new(move |message| provider_redactor.message(message)),
                Arc::new(move || Box::new(stream_redactor.streaming())),
            )?;
            return Ok((
                identity.provider().to_owned(),
                identity.model().to_owned(),
                client,
                Some(custom.redactor),
                false,
            ));
        }
        let selected_explicitly = matches!(
            metadata["factoryModelSelection"]["kind"].as_str(),
            Some("model" | "pack" | "default")
        );
        if !selected_explicitly && self.enabled() {
            return Ok((
                "openai".to_owned(),
                self.model.clone(),
                RigChatProvider::new(&self.provider_url, &self.api_key)?,
                None,
                true,
            ));
        }
        let policy = policy::resolve(&storage.pool, "local", address, storage.integrations)
            .await?
            .ok_or(TurnStartError::ModelUnavailable)?;
        let head = policy
            .selected_pack(Some(&metadata))
            .and_then(|pack| pack["models"].get(0));
        let selected = if selected_explicitly {
            head.map_or(&metadata["currentModelId"], |model| &model["modelId"])
                .as_str()
        } else {
            policy.default_model_id()
        };
        let (provider, model) = selected
            .and_then(|id| id.split_once('/'))
            .filter(|(_, model)| !model.is_empty())
            .ok_or(TurnStartError::ModelUnavailable)?;
        let owner = (policy.scope() == CredentialScope::User).then(|| policy.owner());
        let thinking = head.unwrap_or(&metadata)["thinkingLevel"].as_str();
        let (client, redactor) = if matches!(provider, "openai" | "anthropic" | "mastra") {
            let key = provider_key(storage, "local", owner, get_auth_provider_id(provider))
                .await
                .map_err(|error| match error {
                    CredentialReadError::Storage(error) => TurnStartError::Storage(error),
                    _ => TurnStartError::Failed("session model credential unavailable".to_owned()),
                })?
                .ok_or_else(|| {
                    TurnStartError::CredentialUnavailable(missing_key(owner, provider, model))
                })?;
            let client = match provider {
                "openai" => RigChatProvider::selected(WireKind::OpenAi, &key, thinking)?,
                "anthropic" => RigChatProvider::selected(WireKind::Anthropic, &key, thinking)?,
                "mastra" => RigChatProvider::new(
                    &scarlett_runtime::turn::provider_endpoint::mastra_gateway_base()?,
                    &key,
                )?,
                _ => {
                    return Err(TurnStartError::Failed(
                        "unsupported session model provider".to_owned(),
                    ));
                }
            };
            (client, None)
        } else {
            let custom =
                super::super::factory_custom_providers::turn_provider(storage, provider, owner)
                    .await
                    .map_err(|error| {
                        match error {
                super::super::factory_custom_providers::TurnProviderError::HostedUnsupported => {
                    TurnStartError::ModelUnavailable
                }
                super::super::factory_custom_providers::TurnProviderError::UnavailableScope => {
                    TurnStartError::ModelUnavailable
                }
                super::super::factory_custom_providers::TurnProviderError::Storage(error) => {
                    TurnStartError::Storage(error)
                }
                super::super::factory_custom_providers::TurnProviderError::Invalid => {
                    TurnStartError::Failed("custom provider configuration unavailable".to_owned())
                }
            }
                    })?;
            let provider_redactor = custom.redactor.clone();
            let stream_redactor = custom.redactor.clone();
            let client = RigChatProvider::custom_with_error_redactor(
                &custom.url,
                custom.headers,
                Arc::new(move |message| provider_redactor.message(message)),
                Arc::new(move || Box::new(stream_redactor.streaming())),
            )?;
            (client, Some(custom.redactor))
        };
        Ok((
            provider.to_owned(),
            model.to_owned(),
            client,
            redactor,
            false,
        ))
    }

    async fn start(
        &self,
        registry: &Registry,
        storage: &ProjectReads,
        session_id: &str,
        expected_thread: Option<&str>,
        dispatch: Option<Dispatch<'_>>,
        run_id: &str,
        text: &str,
    ) -> Result<impl Future<Output = TurnDisposition> + Send + 'static + use<>, TurnStartError>
    {
        if expected_thread.is_some_and(queue_reserved) {
            return Err(TurnStartError::ThreadReserved);
        }
        let (thread, resource, events, hub, reservation, route) = {
            let mut sessions = registry.shard(session_id).lock().await;
            let session = resume_session(&mut sessions, storage, session_id)
                .await
                .map_err(|error| TurnStartError::Failed(error.to_string()))?
                .ok_or(TurnStartError::MissingSession)?;
            if queue_reserved(&session.thread) {
                return Err(TurnStartError::ThreadReserved);
            }
            if expected_thread.is_some_and(|thread| thread != session.thread) {
                return Err(TurnStartError::ThreadChanged);
            }
            if let Some(job) = &dispatch
                && session.resource != job.binding.resource_id
            {
                return Err(TurnStartError::Failed(
                    "controller session binding changed before dispatch".to_owned(),
                ));
            }
            let events = session
                .events(&storage.pool)
                .await
                .map_err(|error| TurnStartError::Failed(error.to_string()))?;
            let reservation = self
                .live_runs
                .reserve(&session.thread)
                .map_err(|blocking| TurnStartError::Conflict(blocking.run_id))?;
            (
                session.thread.clone(),
                session.resource.clone(),
                events,
                Arc::clone(&session.hub),
                reservation,
                self.turn_model(
                    storage,
                    Address {
                        resource: &session.resource,
                        thread: &session.thread,
                        session: session_id,
                    },
                    dispatch.as_ref().and_then(|job| job.fleet_plan.as_ref()).map(|plan| &plan.route),
                )
                .await?,
            )
        };
        let meter = dispatch.as_ref().map(|job| Arc::clone(&job.meter));
        let role = dispatch
            .as_ref()
            .and_then(|job| job.role)
            .and_then(|role| {
                std::env::var_os(format!(
                    "SCARLETT_ROLE_{}",
                    role.name().to_ascii_uppercase()
                ))
            })
            .map(|raw| parse_role_config(&raw))
            .transpose()?;
        let run_guard = self.live_runs.begin_run(&thread, run_id, true);
        let history = load_prompt_history(
            &self.pool,
            TurnScope {
                thread_id: &thread,
                resource_id: &resource,
            },
        )
        .await
        .map_err(|error| {
            TurnStartError::Failed(format!("controller turn history failed: {error}"))
        })?;
        let trusted = self.sandbox.as_ref().filter(|_| match &dispatch {
            Some(_) => resource != session_id,
            None => std::env::var_os("SCARLETT_LOCAL_REPOSITORY_MAP").is_none(),
        });
        let checkout = match (trusted, &dispatch) {
            (Some(roots), Some(job)) => {
                let lease = job
                    .claim
                    .publication_lease(&self.pool)
                    .map_err(TurnStartError::Failed)?;
                factory_turn_checkout::provision(&self.pool, job.binding, roots, Some(lease))
                    .await
                    .map_err(TurnStartError::Failed)?
            }
            _ => None,
        };
        let roots = checkout
            .as_ref()
            .map(|checkout| &checkout.roots)
            .or(trusted);
        let is_fleet_dispatch = dispatch.as_ref().is_some_and(|job| job.fleet_plan.is_some());
        let (outcome, feed) = match dispatch {
            Some(job) => {
                let outcome = factory_run_outcome::prepare(storage, job.binding, run_id)
                    .await
                    .map_err(TurnStartError::Failed)?
                    .map(|tool| ReportOutcome {
                        tool,
                        storage: storage.clone(),
                        feed: Arc::clone(job.feed),
                        claim: job.claim,
                    });
                (
                    outcome,
                    Some((Arc::clone(job.feed), job.project.to_owned())),
                )
            }
            None => (None, None),
        };
        let mut schemas = Vec::new();
        let sandbox = if let Some(roots) = roots {
            schemas.push(cargo_schema(RUN_CARGO_TEST));
            schemas.push(cargo_schema(RUN_CARGO_CHECK));
            let roots = roots.clone();
            Some(
                tokio::task::spawn_blocking(move || SandboxToolRunner::new(roots))
                    .await
                    .map_err(|error| TurnStartError::Failed(error.to_string()))?
                    .map_err(|error| TurnStartError::Failed(error.to_string()))?,
            )
        } else {
            None
        };
        if let Some(report) = &outcome {
            schemas.push(report.tool.schema());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let repository = checkout.map(|checkout| {
            Repository::new(checkout, self.pool.clone(), run_id, Arc::clone(&cancel))
        });
        if let Some(repository) = &repository {
            repository
                .schemas(&mut schemas)
                .await
                .map_err(|error| TurnStartError::Failed(error.to_string()))?;
        }
        let sandbox_cancel = sandbox.as_ref().map(SandboxToolRunner::cancel_handle);
        let tools = TurnTools {
            sandbox,
            outcome,
            repository,
        };
        let (provider, mut model, client, redactor, local_default) = route;
        let (instructions, allowed_tools) = match role {
            Some(role) => {
                // Role profiles cannot change provider credentials or grant new tools.
                if local_default && !is_fleet_dispatch {
                    model = role.model;
                }
                retain_role_tools(&mut schemas, &role.allowed_tools);
                (role.instructions, Some(role.allowed_tools))
            }
            None => (self.instructions.clone(), None),
        };
        metered(meter.as_ref(), |meter| {
            meter.model = Some(format!("{provider}/{model}"))
        });
        let config = TurnConfig {
            model,
            provider,
            instructions,
            thread_id: thread.clone(),
            resource_id: resource,
            tools: schemas,
            max_steps: MAX_STEPS,
            yolo: false,
        };
        let mut shutdown = registry.shutdown_receiver();
        if *shutdown.borrow() {
            return Err(TurnStartError::Failed(
                "controller turn cancelled during shutdown".to_owned(),
            ));
        }
        let pool = self.pool.clone();
        let handle = Handle::current();
        let run_id = run_id.to_owned();
        let text = text.to_owned();
        let turn_cancel = Arc::clone(&cancel);
        let cancellation_hub = Arc::clone(&hub);
        let cancellation_thread = thread.clone();
        let cancellation_run = run_id.clone();
        let durable = feed.is_some();
        let turn_meter = meter.clone();
        Ok(async move {
            let terminal = Arc::new(TurnTerminal::default());
            let worker_terminal = Arc::clone(&terminal);
            let worker_events = Arc::clone(&events);
            let worker_feed = feed.clone();
            let saved_error = Arc::new(SavedError::default());
            let worker_saved_error = Arc::clone(&saved_error);
            let mut cancellation = CancelOnDrop::new(
                Arc::clone(&cancel),
                cancellation_hub,
                cancellation_thread,
                cancellation_run,
                sandbox_cancel,
            );
            let join = tokio::task::spawn_blocking(move || {
                drop(reservation);
                let mut run_guard = run_guard;
                let mut failure = None;
                let mut finished = false;
                let mut aborted = false;
                let notify = || {
                    worker_terminal.publish_after_terminal(|| {
                        let mut event =
                            json!({"type":"transcript_committed", "threadId": config.thread_id});
                        if let Some(id) = worker_saved_error.take() {
                            event["persistedErrorMessageId"] = json!(id);
                        }
                        stream::publish_model_events(&worker_events, [event]);
                    })
                };
                let redactor = redactor.as_ref();
                let mut emit = |mut event: Value| {
                    if event["type"].as_str() == Some("usage") {
                        metered(turn_meter.as_ref(), |meter| meter.add(&event["usage"]));
                        return;
                    }
                    if let Some(redactor) = redactor {
                        redactor.event(&mut event);
                    }
                    let changed = matches!(
                        event["type"].as_str(),
                        Some("tool_approval_required" | "tool_end" | "agent_end")
                    );
                    let ended = event["type"] == "agent_end";
                    let suspended = event["reason"] == "suspend";
                    if ended {
                        finished = true;
                        if event["reason"] == "budget_exhausted" {
                            failure = Some("controller turn budget exhausted".to_owned());
                        }
                        aborted = event["reason"] == "aborted" || suspended;
                    }
                    if event.get("type").and_then(Value::as_str) == Some("error") {
                        failure = Some(
                            event
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("provider turn failed")
                                .to_owned(),
                        );
                    }
                    worker_terminal.publish(ended, || {
                        attach_persisted_error(&mut event, &worker_saved_error);
                        if ended || event["type"] == "agent_start" {
                            event["threadId"] = json!(config.thread_id);
                        }
                        if ended {
                            run_guard.agent_end(suspended);
                        }
                        stream::publish_model_events(&worker_events, [event]);
                        if changed && let Some((feed, project)) = &worker_feed {
                            feed.touch(project);
                        }
                    });
                };
                let client = match turn_meter.as_ref() {
                    Some(meter) => {
                        let meter = Arc::clone(meter);
                        let terminal = Arc::clone(&worker_terminal);
                        client.observe_completions(&config.provider, move |usage| {
                            terminal.publish(false, || {
                                metered(Some(&meter), |meter| meter.record_completion(usage));
                            });
                        })
                    }
                    None => client,
                };
                let outcome = run_turn(
                    &config,
                    allowed_tools.as_ref(),
                    &text,
                    &client,
                    tools,
                    &pool,
                    handle,
                    hub,
                    history,
                    &run_id,
                    turn_cancel,
                    redactor,
                    &mut emit,
                    Arc::clone(&worker_saved_error),
                    notify,
                );
                match outcome {
                    Err(error) => {
                        emit(json!({"type": "error", "error": "controller turn failed"}));
                        emit(json!({"type": "agent_end", "reason": "error"}));
                        TurnDisposition::Unknown(error.to_string())
                    }
                    Ok(()) if durable && (aborted || !finished) => TurnDisposition::Unknown(
                        "controller turn did not confirm completion".to_owned(),
                    ),
                    Ok(()) => failure.map_or(TurnDisposition::Complete, TurnDisposition::Failed),
                }
            });
            let error = tokio::select! {
                biased;
                result = timeout(TURN_TIMEOUT, join) => match result {
                    Ok(Ok(result)) => {
                        if matches!(&result, TurnDisposition::Complete) {
                            cancellation.disarm();
                        }
                        return result;
                    }
                    Ok(Err(error)) => {
                        metered(meter.as_ref(), |meter| meter.failure = Some(FailureClass::EnvFailure));
                        format!("controller turn task failed: {error}")
                    }
                    Err(_) => "controller turn timed out".to_owned(),
                },
                _ = shutdown.changed() => {
                    metered(meter.as_ref(), |meter| meter.interrupted = true);
                    "controller turn cancelled during shutdown".to_owned()
                }
            };
            drop(cancellation);
            terminal.publish(true, || {
                let mut event = json!({"type":"agent_end", "reason":"error", "threadId": thread});
                attach_persisted_error(&mut event, &saved_error);
                stream::publish_model_events(&events, [event]);
                if let Some((feed, project)) = feed {
                    feed.touch(&project);
                }
            });
            TurnDisposition::Unknown(error)
        })
    }
}

fn parse_role_config(raw: &OsStr) -> Result<RoleModelConfig, TurnStartError> {
    raw.to_str()
        .and_then(|value| serde_json::from_str::<RoleModelConfig>(value).ok())
        .filter(|role| !role.model.trim().is_empty())
        .ok_or(TurnStartError::InvalidRoleConfig)
}

fn retain_role_tools(schemas: &mut Vec<Value>, allowed: &std::collections::BTreeSet<String>) {
    schemas.retain(|tool| {
        tool["function"]["name"]
            .as_str()
            .is_some_and(|name| allowed.contains(name))
    });
}

fn cargo_schema(name: &str) -> Value {
    let mut properties = json!({
        "package": {"type":"string"},
        "directory": {"type":"string","description":"Optional repository-relative directory containing Cargo.toml and Cargo.lock. Omit for the repository root."}
    });
    let action = if name == RUN_CARGO_TEST {
        properties["filter"] = json!({"type":"string"});
        "Run tests for"
    } else {
        "Type-check"
    };
    json!({
        "type":"function",
        "function":{
            "name":name,
            "description":format!("{action} one Cargo package in the locked sandbox."),
            "parameters":{"type":"object", "properties":properties, "required":["package"], "additionalProperties":false}
        }
    })
}

pub(super) async fn handle_message(
    runtime: &TurnRuntime,
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let session_id = hono_decode_component(session).into_owned();
    let Some(text) = body
        .and_then(|body| body.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
    else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{"field": "message", "message": "Required"}]
            }),
            headers,
        );
    };
    let expected_thread = body.and_then(|body| body.get("threadId"));
    let expected_thread = match expected_thread {
        None => None,
        Some(Value::String(id)) if !id.trim().is_empty() => Some(id.as_str()),
        Some(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"threadId must be a non-empty string"}),
                headers,
            );
        }
    };
    submit_message(
        runtime,
        registry,
        storage,
        session_id,
        expected_thread,
        text,
        headers,
    )
    .await
}

pub(in crate::units) async fn submit_message(
    runtime: &TurnRuntime,
    registry: &Registry,
    storage: &ProjectReads,
    session_id: String,
    expected_thread: Option<&str>,
    text: &str,
    headers: &HeaderMap,
) -> Response {
    let run_id = uuid::Uuid::new_v4().to_string();
    match runtime
        .start(
            registry,
            storage,
            &session_id,
            expected_thread,
            None,
            &run_id,
            text,
        )
        .await
    {
        Ok(task) => {
            tokio::spawn(async move {
                match task.await {
                    TurnDisposition::Complete => {}
                    TurnDisposition::Failed(error) | TurnDisposition::Unknown(error) => {
                        tracing::error!(%error, session = %session_id, run = %run_id, "controller turn failed");
                    }
                    TurnDisposition::Cancelled => {
                        tracing::warn!(session = %session_id, run = %run_id, "controller turn cancelled");
                    }
                    TurnDisposition::Deferred { available_at_ms } => {
                        tracing::warn!(%available_at_ms, session = %session_id, run = %run_id, "controller turn deferred");
                    }
                }
            });
            native_json(StatusCode::OK, json!({"ok": true}), headers)
        }
        Err(TurnStartError::MissingSession) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(&session_id),
            headers,
        ),
        Err(TurnStartError::ThreadChanged) => native_json(
            StatusCode::CONFLICT,
            json!({"error": "This thread is no longer active for this session."}),
            headers,
        ),
        Err(TurnStartError::ThreadReserved) => native_json(
            StatusCode::CONFLICT,
            json!({"error": RESERVED_QUEUE_THREAD_ERROR}),
            headers,
        ),
        Err(TurnStartError::Conflict(blocking_run_id)) => native_json(
            StatusCode::CONFLICT,
            json!({"error": format!("thread already has blocking run {blocking_run_id}")}),
            headers,
        ),
        Err(error) => {
            tracing::error!(%error, session = %session_id, run = %run_id, "controller turn preflight failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "error starting controller turn"}),
                headers,
            )
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(in crate::units) enum TurnStartError {
    #[error("controller model storage failed: {0}")]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Provider(#[from] FactoryError),
    #[error("controller session not found")]
    MissingSession,
    #[error("controller session binding changed before dispatch")]
    ThreadChanged,
    #[error("thread is reserved for queued turns")]
    ThreadReserved,
    #[error("selected session model is unavailable")]
    ModelUnavailable,
    #[error("{0}")]
    CredentialUnavailable(String),
    #[error("thread already has blocking run {0}")]
    Conflict(String),
    #[error("controller role configuration is invalid")]
    InvalidRoleConfig,
    #[error("{0}")]
    Failed(String),
}

impl TurnStartError {
    pub(in crate::units) fn retryable(&self) -> bool {
        matches!(
            self,
            TurnStartError::Storage(_) | TurnStartError::Conflict(_)
        )
    }

    fn environment(&self) -> bool {
        matches!(
            self,
            TurnStartError::Storage(_)
                | TurnStartError::ModelUnavailable
                | TurnStartError::CredentialUnavailable(_)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::units) enum TurnReadinessError {
    SessionUnavailable,
    MissingFleetRoute,
    ModelUnavailable,
    CredentialUnavailable,
    ThreadReserved,
    Internal,
}

fn readiness_error(error: TurnStartError) -> TurnReadinessError {
    match error {
        TurnStartError::ModelUnavailable => TurnReadinessError::ModelUnavailable,
        TurnStartError::CredentialUnavailable(_) => TurnReadinessError::CredentialUnavailable,
        TurnStartError::ThreadReserved => TurnReadinessError::ThreadReserved,
        _ => TurnReadinessError::Internal,
    }
}

#[cfg(test)]
#[path = "factory-controller-turn-tests.rs"]
mod tests;

#[cfg(test)]
mod role_policy_tests {
    use super::{OsStr, RoleModelConfig, parse_role_config, retain_role_tools};
    use scarlett_runtime::turn::FactoryError;
    use scarlett_runtime::turn::controller_chat::{CancelFlag, ChatProvider, ChatReply};
    use scarlett_runtime::turn::controller_turn::{
        ApprovalDecision, ApprovalGate, Clock, IdSource, RowSink, ToolRunner, TurnConfig, TurnDeps,
        send_role_streaming,
    };
    use scarlett_runtime::turn::thread_history::ThreadHistory;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};

    #[test]
    fn invalid_role_settings_are_rejected() {
        for raw in [
            "not json",
            r#"{"model":"model","instructions":"work"}"#,
            r#"{"model":" ","instructions":"work","allowed_tools":[]}"#,
            r#"{"model":"model","instructions":"work","allowed_tools":[],"unexpected":true}"#,
        ] {
            assert!(
                parse_role_config(OsStr::new(raw)).is_err(),
                "accepted {raw}"
            );
        }
        let valid = parse_role_config(OsStr::new(
            r#"{"model":"model","instructions":"work","allowed_tools":["read"]}"#,
        ));
        assert_eq!(valid.expect("valid role config").model, "model");
    }

    #[test]
    fn resumed_coding_turn_applies_role_tools_and_continues_history() {
        let fixture = RoleModelConfig {
            model: "coding-model".to_owned(),
            instructions: "Implement the change".to_owned(),
            allowed_tools: BTreeSet::from(["read".to_owned(), "write".to_owned()]),
        };
        let mut tools = vec![
            json!({"type":"function", "function":{"name":"read"}}),
            json!({"type":"function", "function":{"name":"write"}}),
            json!({"type":"function", "function":{"name":"publish"}}),
        ];
        retain_role_tools(&mut tools, &fixture.allowed_tools);
        let names = tools
            .iter()
            .map(|tool| tool["function"]["name"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, [Some("read"), Some("write")]);
        let provider =
            FixtureProvider::new(vec![tool_frame("publish-call", "publish"), final_frame()]);
        let mut runner = FixtureRunner::default();
        let mut sink = FixtureSink::default();
        let mut approval = FixtureApproval;
        let mut ids = FixtureIds;
        let clock = FixtureClock;
        let history = ResumedCodingHistory;
        let config = TurnConfig {
            model: fixture.model,
            provider: "fixture".to_owned(),
            instructions: fixture.instructions,
            thread_id: "coding-thread".to_owned(),
            resource_id: "coding-project".to_owned(),
            tools,
            max_steps: 2,
            yolo: false,
        };
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut events = Vec::new();
        send_role_streaming(
            &config,
            "continue coding",
            &fixture.allowed_tools,
            TurnDeps {
                provider: &provider,
                ids: &mut ids,
                clock: &clock,
                tools: &mut runner,
                approval: &mut approval,
                cancel,
                history: &history,
                sink: &mut sink,
            },
            &mut |event| events.push(event),
        )
        .expect("resumed role turn succeeds");
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0]["messages"].as_array().is_some_and(|messages| {
            messages.iter().any(|message| {
                message["role"] == "user"
                    && message["content"] == "Continue the existing implementation"
            })
        }));
        assert_eq!(requests[0]["tools"].as_array().unwrap().len(), 2);
        assert!(runner.calls.is_empty());
        assert!(requests[1]["messages"].as_array().is_some_and(|messages| {
            messages.iter().any(|message| {
                message["role"] == "tool"
                    && message["content"] == "tool is not permitted for this role"
            })
        }));
        assert!(events.iter().any(|event| {
            event["type"] == "tool_end"
                && event["toolCallId"] == "publish-call"
                && event["denied"] == true
        }));
    }

    struct FixtureProvider {
        replies: Mutex<Vec<Value>>,
        requests: Mutex<Vec<Value>>,
    }

    impl FixtureProvider {
        fn new(replies: Vec<Value>) -> Self {
            Self {
                replies: Mutex::new(replies),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl ChatProvider for FixtureProvider {
        fn stream(&self, body: &Value, _cancel: &CancelFlag) -> Result<ChatReply, FactoryError> {
            self.requests
                .lock()
                .map_err(|_| FactoryError::new("requests poisoned"))?
                .push(body.clone());
            let reply = self
                .replies
                .lock()
                .map_err(|_| FactoryError::new("replies poisoned"))?
                .remove(0);
            Ok(ChatReply::Stream(Box::new(vec![Ok(reply)].into_iter())))
        }
    }

    fn tool_frame(id: &str, name: &str) -> Value {
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":name,"arguments":"{}"}}]},"finish_reason":"tool_calls"}]})
    }

    fn final_frame() -> Value {
        json!({"choices":[{"delta":{"content":"Done"},"finish_reason":"stop"}]})
    }

    #[derive(Default)]
    struct FixtureRunner {
        calls: Vec<String>,
    }

    impl ToolRunner for FixtureRunner {
        fn run(&mut self, name: &str, _args: &Value) -> Result<Value, FactoryError> {
            self.calls.push(name.to_owned());
            Ok(json!({"ok":true}))
        }
    }

    #[derive(Default)]
    struct FixtureSink {
        rows: Vec<Value>,
    }

    impl RowSink for FixtureSink {
        fn save(&mut self, rows: &[Value]) -> Result<(), FactoryError> {
            self.rows.extend_from_slice(rows);
            Ok(())
        }
    }

    struct FixtureApproval;

    impl ApprovalGate for FixtureApproval {
        fn decide(
            &mut self,
            _call_id: &str,
            _name: &str,
            _args: &Value,
        ) -> Result<ApprovalDecision, FactoryError> {
            Ok(ApprovalDecision::Approved)
        }
    }

    struct FixtureIds;

    impl IdSource for FixtureIds {
        fn next_id(&mut self) -> String {
            "fixture-id".to_owned()
        }
    }

    struct FixtureClock;

    impl Clock for FixtureClock {
        fn now(&self) -> String {
            "2026-01-01T00:00:00Z".to_owned()
        }
    }

    struct ResumedCodingHistory;

    impl ThreadHistory for ResumedCodingHistory {
        fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
            Ok(Vec::new())
        }

        fn prompt_messages(&self) -> Result<Vec<Value>, FactoryError> {
            Ok(vec![
                json!({"role":"user", "content":"Continue the existing implementation"}),
            ])
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_turn(
    config: &TurnConfig,
    allowed_tools: Option<&std::collections::BTreeSet<String>>,
    text: &str,
    provider: &RigChatProvider,
    mut tools: TurnTools,
    pool: &PgPool,
    handle: Handle,
    hub: Arc<scarlett_runtime::turn::approval_park::ApprovalHub>,
    history: impl ThreadHistory,
    run_id: &str,
    cancel: Arc<AtomicBool>,
    redactor: Option<&super::super::factory_custom_providers::TurnErrorRedactor>,
    emit: &mut dyn FnMut(Value),
    saved_error: Arc<SavedError>,
    notify: impl FnMut(),
) -> Result<(), FactoryError> {
    let mut ids = UuidIds;
    let clock = WallClock;
    let mut approval = ParkingApprovalGate::new(hub, &config.thread_id, run_id);
    let mut sink = TurnRowSink {
        inner: PgTurnRowSink::new(
            handle,
            pool.clone(),
            TurnStoreScope::new(&config.thread_id, &config.resource_id),
        ),
        notify,
        saved_error,
    };
    let deps = TurnDeps {
        provider,
        ids: &mut ids,
        clock: &clock,
        tools: &mut tools,
        approval: &mut approval,
        cancel,
        history: &history,
        sink: &mut sink,
    };
    let result = match allowed_tools {
        Some(tools) => send_role_streaming(config, text, tools, deps, emit),
        None => send_streaming(config, text, deps, emit),
    };
    match result {
        Ok(_) => Ok(()),
        Err(error) => match redactor {
            Some(redactor) => Err(FactoryError::new(redactor.message(&error.to_string()))),
            None => Err(error),
        },
    }
}

struct CancelOnDrop {
    cancel: Arc<AtomicBool>,
    hub: Arc<ApprovalHub>,
    thread: String,
    run: String,
    sandbox: Option<CancelHandle>,
    armed: bool,
}

impl CancelOnDrop {
    fn new(
        cancel: Arc<AtomicBool>,
        hub: Arc<ApprovalHub>,
        thread: String,
        run: String,
        sandbox: Option<CancelHandle>,
    ) -> Self {
        Self {
            cancel,
            hub,
            thread,
            run,
            sandbox,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.cancel.store(true, Ordering::Relaxed);
            if let Some(handle) = &self.sandbox {
                let _ = handle.cancel();
            }
            let scope = GateScope {
                thread: Field::Is(&self.thread),
                run: Field::Is(&self.run),
                ..GateScope::default()
            };
            let _ = self.hub.cancel(&scope);
        }
    }
}

struct UuidIds;

impl IdSource for UuidIds {
    fn next_id(&mut self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
}

struct WallClock;

impl Clock for WallClock {
    fn now(&self) -> String {
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }
}

struct ReportOutcome {
    tool: factory_run_outcome::OutcomeTool,
    storage: ProjectReads,
    feed: Arc<Feed>,
    claim: factory_run_outcome::OutcomeClaim,
}

struct TurnTools {
    sandbox: Option<SandboxToolRunner>,
    outcome: Option<ReportOutcome>,
    repository: Option<Repository>,
}

impl ToolRunner for TurnTools {
    fn run(&mut self, name: &str, args: &Value) -> Result<Value, FactoryError> {
        if name == "factory_report_outcome"
            && let Some(report) = &mut self.outcome
        {
            return Handle::current()
                .block_on(
                    report
                        .tool
                        .execute(&report.storage, &report.feed, &report.claim, args),
                )
                .map_err(FactoryError::new);
        }
        if matches!(
            name,
            repository::READ | repository::APPLY | repository::PUBLISH
        ) && let Some(repository) = &mut self.repository
        {
            return repository.run(name, args);
        }
        let result = self
            .sandbox
            .as_mut()
            .ok_or_else(|| FactoryError::new(format!("unsupported tool: {name}")))?
            .run(name, args);
        if let Some(repository) = &mut self.repository {
            repository.record_build(name, args, &result);
        }
        result
    }
}
