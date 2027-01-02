use super::Feed;
use super::ProjectReads;
use super::intake_registry::registry_snapshot;
use super::intake_sample::{CARD_SQL, card_wire_for_facts};
use super::route_dispatch_supervisor::PumpOutcome;
use super::agent_controller::{
    FailureLabel, FleetAdmission, FleetKickoff, FleetPrepareError, Registry, TurnDisposition,
    TurnMeter, TurnRuntime, UNANSWERED_REQUEST, failure_label,
};
use super::webhooks::authoring;
use scarlett_core::admission::{Actor, AdmissionGate, GateDecision, ItemGate, admission};
use scarlett_core::board_engine::attach_linked::pull_request_review_phase;
use scarlett_core::board_engine::board::{Board, Boards};
use scarlett_core::board_engine::card_facts::card_rule_facts;
use scarlett_core::board_engine::factory_contract::has_pull_request;
use scarlett_core::board_engine::phase_automation::{
    Decision as PhaseDecision, StageEntry, WorkItem, auto_approved_exit_tool, starts_in_auto_phase,
};
use scarlett_core::board_engine::rule_group::JsRuleEvaluator;
use scarlett_core::contracts::factory_dispatch_errors::{FailureCode, RUN_STOPPED};
use scarlett_core::contracts::factory_dispatch_settle::AttemptError;
use scarlett_runtime::dispatcher::effects::{
    DispatchAttempt, PgDecisionStore, SystemClock, dispatch_decision,
};
use scarlett_runtime::dispatcher::pending_store::PgPendingStartStore;
use scarlett_runtime::dispatcher::serve::{PendingHandler, PendingStartDisposition, Serve, serve};
use scarlett_runtime::dispatcher::{Dispatcher, LEASE_MS};
use scarlett_runtime::events::{RunEnd, RunOutcome, Usage};
use scarlett_runtime::feed::memory_broker::MemoryBroker;
use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
use scarlett_runtime::pg::factory_dispatch_leases::{
    DeferredDecisionRow, LeaseClaim, LeaseIdentity, claim_gitlab_authoring,
    propose_deferred_decision,
};
use scarlett_runtime::pg::factory_dispatch_settle::Admission;
use scarlett_runtime::pg::factory_dispatch_settle::DecisionEffects;
use scarlett_runtime::pg::factory_open_runs::FactoryOpenRun;
use scarlett_runtime::run_start::StartError;
use scarlett_runtime::run_start::pending_start::{ActiveBinding, PendingStart, PendingStartStore};
use scarlett_runtime::run_start::session::RunBinding;
use scarlett_runtime::turn::FactoryError;
use serde_json::{Map, Value};
use sqlx::PgPool;
use sqlx::Row;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, watch};

#[path = "dispatch-runtime/maintenance.rs"]
mod maintenance;
use maintenance::Maintenance;

#[path = "dispatch-kickoff-settlement.rs"]
pub(super) mod kickoff_settlement;
use kickoff_settlement::{Attempt, Recovery, persist_kickoff_completion};

#[path = "dispatch-telemetry-settlement.rs"]
mod telemetry_settlement;

type DispatchError = Box<dyn std::error::Error + Send + Sync>;
#[derive(Clone)]
pub(crate) struct Runtime {
    pub(super) registry: Arc<Registry>,
    pub(super) turns: Arc<TurnRuntime>,
    pub(super) live_runs: Arc<LiveRunRegistry>,
    pub(crate) wake: Arc<Notify>,
    #[cfg(test)]
    shutdown: watch::Sender<bool>,
}

struct ShutdownControllersOnDrop(Arc<Registry>);

impl Drop for ShutdownControllersOnDrop {
    fn drop(&mut self) {
        self.0.signal_shutdown();
    }
}

async fn supervise_with_drain<T, D: Future<Output = ()>>(
    supervisor: impl Future<Output = T>,
    drain: impl FnOnce(watch::Receiver<bool>) -> D,
) -> T {
    let (stop, receiver) = watch::channel(false);
    let (result, ()) = tokio::join!(
        async {
            let result = supervisor.await;
            stop.send_replace(true);
            result
        },
        drain(receiver),
    );
    result
}

impl Runtime {
    #[cfg(test)]
    pub(in crate::units) fn with_test_turn_provider(mut self, pool: PgPool, base: String) -> Self {
        self.turns = Arc::new(TurnRuntime::for_test_provider(pool, self.live_runs.clone(), base));
        self
    }

    #[cfg(test)]
    pub(crate) fn new(pool: PgPool, shutdown: watch::Receiver<bool>) -> Self {
        let policy = scarlett_runtime::funding_policy::FundingPolicy::load_from_env()
            .expect("the test's funding policy is valid");
        Self::with_fleet_config(pool, shutdown, None, policy.map(Arc::new))
    }

    pub(crate) fn with_fleet_config(
        pool: PgPool,
        shutdown: watch::Receiver<bool>,
        fleet_config: Option<Arc<scarlett_runtime::fleet_config::FleetConfig>>,
        funding_policy: Option<Arc<scarlett_runtime::funding_policy::FundingPolicy>>,
    ) -> Self {
        let live_runs = Arc::new(LiveRunRegistry::default());
        let (shutdown_signal, registry_shutdown) = watch::channel(*shutdown.borrow());
        Self {
            registry: Arc::new(Registry::with_shutdown_sender(
                registry_shutdown,
                shutdown_signal.clone(),
            )),
            turns: Arc::new(TurnRuntime::from_env(
                pool,
                live_runs.clone(),
                fleet_config,
                funding_policy,
            )),
            live_runs,
            wake: Arc::new(Notify::new()),
            #[cfg(test)]
            shutdown: shutdown_signal,
        }
    }

    #[cfg(test)]
    pub(crate) fn controller_shutdown(&self) -> watch::Sender<bool> {
        self.shutdown.clone()
    }

    pub(crate) fn run(
        self,
        storage: ProjectReads,
        feed: Arc<Feed>,
        shutdown: watch::Receiver<bool>,
    ) -> impl Future<Output = u64> + Send + 'static {
        let shutdown_on_drop = ShutdownControllersOnDrop(Arc::clone(&self.registry));
        async move {
            let _shutdown_on_drop = shutdown_on_drop;
            let telemetry_enabled = super::observability_store::enabled();
            let telemetry_pool = storage.pool.clone();
            let owner = format!("factory:{}", uuid::Uuid::new_v4());
            tracing::error!("Factory dispatcher online: {owner}");
            let dispatcher = Dispatcher::with_ledger(
                owner.clone(),
                storage.pool.clone(),
                storage.dispatch_limits,
                storage.run_slots.clone(),
            )
            .with_supported_claims()
            .with_pause(storage.dispatch_pause.clone());
            let effects = Effects {
                runtime: self,
                storage,
                feed,
                owner: owner.clone(),
            };
            let maintenance = Maintenance::new(effects.clone());
            let broker = MemoryBroker::new();
            let worker_effects = effects.clone();
            let worker_owner = owner.clone();
            let supervisor = super::dispatch_supervisor::supervise_dispatcher(
                shutdown,
                move |mut dispatcher_shutdown_rx| async move {
                    let mut dispatcher = dispatcher;
                    serve(Serve {
                        dispatcher: &mut dispatcher,
                        broker: &broker,
                        origin: &worker_owner,
                        wake: worker_effects.runtime.wake.clone(),
                        shutdown: &mut dispatcher_shutdown_rx,
                        decision_effects: &worker_effects,
                        pending_handler: &worker_effects,
                        maintenance,
                    })
                    .await
                },
            );
            let settled = supervise_with_drain(
                async {
                    let settled = supervisor.await;
                    effects.runtime.registry.signal_shutdown();
                    settled
                },
                |stop| {
                    let telemetry_pool = telemetry_pool.clone();
                    async move {
                        #[cfg(target_os = "linux")]
                        tokio::join!(
                            telemetry_settlement::run_drain(telemetry_pool.clone(), stop.clone(), telemetry_enabled),
                            scarlett_runtime::run_api::post_merge::drain(&telemetry_pool, stop),
                        );
                        #[cfg(not(target_os = "linux"))]
                        telemetry_settlement::run_drain(telemetry_pool.clone(), stop, telemetry_enabled).await;
                    }
                },
            )
            .await;
            if telemetry_enabled {
                loop {
                    match telemetry_settlement::drain(&telemetry_pool).await {
                        Ok(0) => break,
                        Ok(_) => {}
                        Err(error) => {
                            tracing::warn!(%error, "Scarlett kickoff telemetry shutdown drain failed");
                            break;
                        }
                    }
                }
            }
            settled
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
        if self.storage.dispatch_pause.refresh().await {
            return Ok(PumpOutcome::Idle(None));
        }
        let pool = &self.storage.pool;
        let now = SystemClock::now_ms();
        let lease = LeaseClaim {
            owner_id: &self.owner,
            now_ms: now,
            lease_expires_at_ms: now + LEASE_MS,
            limit: 1,
        };
        let Some(row) = claim_gitlab_authoring(pool, lease, None).await?.pop() else {
            return Ok(PumpOutcome::Idle(None));
        };
        let attempt = DispatchAttempt {
            owner_id: row.lease_owner.as_deref().ok_or_else(|| {
                sqlx::Error::Protocol("Claimed GitLab decision missing lease owner".into())
            })?,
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

    async fn registered_child(
        &self,
        row: &DeferredDecisionRow,
    ) -> Result<Option<(String, Option<String>, Option<String>, bool)>, AttemptError> {
        sqlx::query_as(
            "SELECT s.status, s.failure_code, s.last_error,
                    EXISTS (SELECT 1 FROM factory_manual_run_consents c
                            WHERE c.org_id = s.org_id AND c.factory_project_id = s.factory_project_id
                              AND c.consumed_pending_start_id = s.id AND c.consumed_at IS NOT NULL)
             FROM factory_pending_starts s
             WHERE s.org_id=$1 AND s.factory_project_id=$2 AND s.kickoff_key=$3",
        )
        .bind(&row.org_id)
        .bind(&row.factory_project_id)
        .bind(super::decision_kickoff::kickoff_key(row))
        .fetch_optional(&self.storage.pool)
        .await
        .map_err(|error| {
            tracing::warn!(%error, decision_id = %row.id, "Could not read registered Factory kickoff");
            AttemptError::Postponed { available_at_ms: None }
        })
    }
}

impl DecisionEffects for Effects {
    async fn has_registered_child(&self, row: &DeferredDecisionRow) -> Result<bool, AttemptError> {
        Ok(self.registered_child(row).await?.is_some())
    }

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

    async fn execute(&self, row: &DeferredDecisionRow, now: i64) -> Result<(), AttemptError> {
        if authoring::is_follow_up(row) {
            return authoring::retry(&self.runtime.live_runs, &self.storage, row).await;
        }
        let status = self.registered_child(row).await?;
        match status.as_ref().map(|(status, _, _, _)| status.as_str()) {
            Some("sent") => return Ok(()),
            Some("failed") => {
                let (_, code, message, manual) = status
                    .as_ref()
                    .ok_or_else(|| AttemptError::plain("Factory failed kickoff row disappeared"))?;
                let typed_code = code
                    .as_deref()
                    .and_then(FailureCode::parse)
                    .unwrap_or(FailureCode::RunFailed);
                let safe_message = if *manual {
                    message
                        .as_deref()
                        .unwrap_or(typed_code.metadata().label)
                        .to_owned()
                } else if matches!(
                    typed_code,
                    FailureCode::ManualApprovalRequired | FailureCode::RunAllowanceSpent
                ) {
                    typed_code.metadata().label.to_owned()
                } else if message.as_deref() == Some(RUN_STOPPED) {
                    RUN_STOPPED.to_owned()
                } else if message.as_deref() == Some(UNANSWERED_REQUEST) {
                    UNANSWERED_REQUEST.to_owned()
                } else {
                    "Factory provider run exhausted its retries".to_owned()
                };
                return Err(AttemptError::Failed {
                    code: typed_code,
                    rule_rejected_settled: true,
                    message: safe_message,
                });
            }
            None if !super::decision_kickoff::enqueue(&self.storage, &self.feed, row)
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

fn storage_error(error: sqlx::Error) -> StartError {
    StartError::unknown(FactoryError::database(&error).0)
}

fn metered_end(meter: &TurnMeter, requested: RunOutcome) -> RunEnd<'_> {
    let outcome = match (requested, meter.interrupted) {
        (RunOutcome::Error, true) => RunOutcome::Interrupted,
        (outcome, _) => outcome,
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
        allowance_spent: meter.allowance_spent && outcome == RunOutcome::Error,
    }
}

fn defer_kickoff(record: &PendingStart, reason: &'static str) -> PendingStartDisposition {
    tracing::warn!(
        pending_start_id = %record.id,
        attempts = record.attempts,
        reason,
        "Factory kickoff deferred"
    );
    PendingStartDisposition::Defer {
        available_at_ms: SystemClock::now_ms().saturating_add(5_000),
    }
}

fn trusted_binding(binding: &ActiveBinding) -> bool {
    binding.started_by.as_deref().is_some_and(|actor| !actor.is_empty())
}

impl Effects {
    async fn finish_kickoff(&self, attempt: &Attempt<'_>, id: &str) -> PendingStartDisposition {
        use super::run_outcome::{self as phase, FinishError, Finished};

        let record = attempt.record;
        let mut store = PgPendingStartStore {
            pool: self.storage.pool.clone(),
            owner_id: attempt.owner.to_owned(),
        };
        let ingress = format!("phase-outcome:{}:{id}", record.binding_id);
        let result = match phase::phase_outcome_recorded(
            &self.storage,
            &record.org_id,
            &record.factory_project_id,
            &ingress,
        )
        .await
        {
            Ok(Some(previous)) => Ok(previous),
            Ok(None) => match store.active_binding(record).await {
                Ok(Some(active)) if trusted_binding(&active) => {
                    phase::finish(&self.storage, &self.feed, &active.run, id).await
                }
                Ok(_) => Ok(Finished::Superseded),
                Err(error) => Err(FinishError::Store(format!("{error:?}"))),
            },
            Err(error) => Err(error),
        };
        match result {
            Ok(Finished::Accepted | Finished::NoReport | Finished::Superseded) => {
                PendingStartDisposition::Complete
            }
            Err(FinishError::Store(error)) => {
                tracing::warn!(%error, kickoff = id, "Could not finish audited kickoff");
                defer_kickoff(attempt.record, "kickoff_finish_store")
            }
            Err(FinishError::Contended) => {
                defer_kickoff(attempt.record, "kickoff_finish_contended")
            }
        }
    }

    async fn resume_kickoff(
        &self,
        attempt: &Attempt<'_>,
    ) -> Result<Recovery, kickoff_settlement::Error> {
        let (mut tx, disposition) = attempt
            .resume(
                &self.storage.pool,
                SystemClock::now_ms(),
                super::observability_store::enabled(),
            )
            .await?;
        if disposition != Recovery::Settled {
            attempt.verify_claim(&mut tx).await?;
        }
        tx.commit().await?;
        Ok(disposition)
    }

    async fn launch_kickoff(
        &self,
        attempt: &Attempt<'_>,
        active: ActiveBinding,
        message: &str,
    ) -> Result<PendingStartDisposition, StartError> {
        let pool = &self.storage.pool;
        let record = attempt.record;
        let binding = &active.run;
        let (branch, approved_by, skill): (String, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT b.branch, d.approved_by, d.decision->>'skillName' FROM factory_run_bindings b
             LEFT JOIN factory_deferred_decisions d ON d.org_id=b.org_id
               AND d.factory_project_id=b.factory_project_id
               AND d.work_item_id=b.work_item_id
               AND $4='decision:' || d.id::text || ':' || d.delivery_generation::text
             WHERE b.id=$1::uuid AND b.status='active' AND b.org_id=$2
               AND b.factory_project_id=$3 AND b.stop_requested_at IS NULL",
        )
        .bind(&binding.id)
        .bind(&record.org_id)
        .bind(&record.factory_project_id)
        .bind(&record.kickoff_key)
        .fetch_one(pool)
        .await
        .map_err(storage_error)?;
        use scarlett_runtime::run_start::checkout::{BUILD_SKILL, check_build_repository};
        if skill.as_deref() == Some(BUILD_SKILL) {
            let admission = if binding.resource_id != record.factory_project_id {
                Err(
                    "Cannot start factory-build without a trusted Factory project repository."
                        .to_owned(),
                )
            } else {
                let repository: Option<String> = sqlx::query_scalar(
                    "SELECT NULLIF(metadata->>'factoryProjectRepositoryId', '') FROM scarlett_threads
                     WHERE id=$1 AND \"resourceId\"=$2",
                )
                .bind(&binding.thread_id)
                .bind(&binding.resource_id)
                .fetch_one(pool)
                .await
                .map_err(storage_error)?;
                check_build_repository(
                    &record.org_id,
                    &record.factory_project_id,
                    repository.as_deref(),
                )
                .await
            };
            if let Err(reason) = admission {
                return refuse_build_repository(attempt, pool, &reason).await;
            }
        }
        let now = SystemClock::now_ms();
        let run = FactoryOpenRun {
            kickoff_id: attempt.run_id(),
            binding_id: binding.id.clone(),
            role: active.role,
            started_by: approved_by.or(active.started_by)
                .filter(|actor| super::audit_read::is_human_actor_id(actor))
                .unwrap_or_else(|| "factory-rule-dispatcher".to_owned()),
            org_id: active.org_id,
            factory_project_id: active.factory_project_id,
            work_item_id: active.work_item_id,
            work_item_name: active.title,
            session_id: binding.session_id.clone(),
            thread_id: binding.thread_id.clone(),
            branch,
            owner_id: Some(attempt.owner.to_owned()),
            heartbeat_at: Some(now),
            started_at: Some(now),
        };
        let feedback = kickoff_settlement::retry_evidence::feedback(pool, record, &run)
            .await.map_err(storage_error)?;
        let regressions = kickoff_settlement::retry_evidence::visible_regressions(pool, record, &run)
            .await.map_err(storage_error)?;
        let prompt = match (feedback, regressions) {
            (None, None) => None,
            (Some(note), None) | (None, Some(note)) => Some(format!("{message}\n\n{note}")),
            (Some(note), Some(tests)) => Some(format!("{message}\n\n{note}\n\n{tests}")),
        };
        match self
            .runtime
            .turns
            .ready_for_binding(&self.runtime.registry, &self.storage, binding, Some(&run))
            .await
        {
            Ok(()) => {}
            Err(super::agent_controller::TurnReadinessError::ModelUnavailable) => {
                return Ok(defer_kickoff(record, "model_unavailable"));
            }
            Err(super::agent_controller::TurnReadinessError::CustomProviderUnavailable) => {
                return Ok(defer_kickoff(record, "custom_provider_unavailable"));
            }
            Err(super::agent_controller::TurnReadinessError::ChatRouteUnavailable(_)) => {
                return Ok(defer_kickoff(record, "model_unavailable"));
            }
            Err(super::agent_controller::TurnReadinessError::CredentialUnavailable) => {
                return Ok(defer_kickoff(record, "credential_unavailable"));
            }
            Err(super::agent_controller::TurnReadinessError::MissingFleetRoute) => {
                return Ok(defer_kickoff(record, "model_unavailable"));
            }
            Err(super::agent_controller::TurnReadinessError::SessionUnavailable) => {
                return Err(StartError::failed(
                    FailureCode::SessionUnavailable,
                    "Binding session unavailable or mismatched",
                ));
            }
            Err(super::agent_controller::TurnReadinessError::ThreadReserved) => {
                return Err(StartError::failed(
                    FailureCode::RunConfigurationInvalid,
                    super::agent_generate::RESERVED_QUEUE_THREAD_ERROR,
                ));
            }
            Err(super::agent_controller::TurnReadinessError::Internal) => {
                return Err(StartError::unknown("Controller model preflight failed"));
            }
        }
        let (cancel, _registration) = self
            .runtime
            .turns
            .register_kickoff_cancellation(&self.runtime.registry, &self.storage, &run)
            .await
            .map_err(|error| {
                StartError::failed(FailureCode::SessionUnavailable, error.to_string())
            })?;
        let admission = match self
            .runtime
            .turns
            .reserve_fleet_turn(&run, &run.kickoff_id, &run.work_item_id)
            .await
        {
            Ok(admission) => admission,
            Err(super::agent_controller::FleetAdmissionFailure::Preflight(
                super::agent_controller::FleetPreflightError::PressureDeferred {
                    available_at_ms,
                },
            )) => {
                tracing::warn!(pending_start_id = %record.id, reason = "fleet_pressure", "Factory kickoff deferred");
                return Ok(PendingStartDisposition::Defer { available_at_ms });
            }
            Err(super::agent_controller::FleetAdmissionFailure::Preflight(error)) => {
                return Err(StartError::unknown(error.to_string()));
            }
            Err(super::agent_controller::FleetAdmissionFailure::Ledger(error)) => {
                return Err(StartError::unknown(error.to_string()));
            }
        };
        let opened = Arc::new(Notify::new());
        let (admission, kickoff) = match admission {
            FleetAdmission::Deferred { available_at_ms } => {
                tracing::warn!(pending_start_id = %record.id, reason = "fleet_admission_deferred", "Factory kickoff deferred");
                return Ok(PendingStartDisposition::Defer { available_at_ms });
            }
            FleetAdmission::Reserved { plan, turn } => {
                let audit = plan.audit();
                let pool = pool.clone();
                let record = record.clone();
                let owner = attempt.owner.to_owned();
                let run = run.clone();
                let feed = Arc::clone(&self.feed);
                let project = record.factory_project_id.clone();
                let opened = Arc::clone(&opened);
                let kickoff = Some(Box::new(move |fence, _context| {
                    let future = async move {
                        let attempt = Attempt {
                            record: &record,
                            owner: &owner,
                        };
                        attempt
                            .open(&pool, &run, SystemClock::now_ms(), Some(audit))
                            .await
                            .map_err(FleetPrepareError::Kickoff)?;
                        opened.notify_one();
                        feed.touch(&project);
                        Ok(fence)
                    };
                    Box::pin(future)
                        as std::pin::Pin<
                            Box<
                                dyn Future<
                                        Output = Result<
                                            scarlett_runtime::fleet_workspace::WorkspaceFence,
                                            FleetPrepareError,
                                        >,
                                    > + Send,
                            >,
                        >
                }) as FleetKickoff<FleetPrepareError>);
                (FleetAdmission::Reserved { plan, turn }, kickoff)
            }
            FleetAdmission::Unconfigured => {
                if let Err(error) = attempt.open(pool, &run, now, None).await {
                    return settlement_failure(attempt.record, error);
                }
                opened.notify_one();
                self.changed(&record.factory_project_id);
                (FleetAdmission::Unconfigured, None)
            }
        };
        self.run_provider(
            attempt,
            binding,
            &run,
            (prompt.as_deref().unwrap_or(message), skill.as_deref(), &cancel),
            (admission, kickoff),
            &opened,
        )
        .await
    }

    async fn run_provider(
        &self,
        attempt: &Attempt<'_>,
        binding: &RunBinding,
        run: &FactoryOpenRun,
        prompt: (&str, Option<&str>, &Arc<std::sync::atomic::AtomicBool>),
        (admission, kickoff): (FleetAdmission, Option<FleetKickoff<FleetPrepareError>>),
        opened: &Notify,
    ) -> Result<PendingStartDisposition, StartError> {
        let pool = &self.storage.pool;
        let turn = self.runtime.turns.dispatch(
            &self.runtime.registry,
            &self.storage,
            (&self.feed, run),
            binding,
            super::run_outcome::OutcomeClaim::new(attempt.record, attempt.owner),
            prompt,
            admission,
            kickoff,
        );
        tokio::pin!(turn);
        let mut opened = Some(opened);
        let turn_result = loop {
            tokio::select! {
                result = &mut turn => break result,
                _ = async {
                    if let Some(opened) = opened.take() {
                        opened.notified().await;
                    }
                    tokio::time::sleep(Duration::from_secs(10)).await;
                } => {
                    match attempt.heartbeat(pool, &run.kickoff_id, SystemClock::now_ms()).await {
                        Ok(()) => {}
                        Err(kickoff_settlement::Error::OwnershipLost) => return Err(StartError::Stopped),
                        Err(error) => tracing::warn!(%error, "Kickoff heartbeat failed"),
                    }
                }
            }
        };
        let (meter, result) = match turn_result {
            Ok(result) => result,
            Err(FleetPrepareError::Kickoff(error)) => return settlement_failure(attempt.record, error),
            Err(FleetPrepareError::Setup(_)) if prompt.2.load(std::sync::atomic::Ordering::Acquire) => {
                return match attempt.stop_before_provider(pool, SystemClock::now_ms(), &run.work_item_id).await {
                    Ok(()) => Ok(PendingStartDisposition::Settled),
                    Err(error) => settlement_failure(attempt.record, error),
                };
            }
            Err(FleetPrepareError::Setup(super::agent_controller::TurnStartError::BuildRepositoryRequired(reason))) => {
                return refuse_build_repository(attempt, pool, &reason).await;
            }
            Err(FleetPrepareError::Setup(super::agent_controller::TurnStartError::Storage(_))) => {
                return Ok(defer_kickoff(attempt.record, "setup_storage_failure"));
            }
            Err(FleetPrepareError::Setup(super::agent_controller::TurnStartError::Conflict(_))) => {
                return Ok(defer_kickoff(attempt.record, "setup_run_conflict"));
            }
            Err(FleetPrepareError::Setup(super::agent_controller::TurnStartError::FundingExhausted(message))) => {
                tracing::warn!(pending_start_id = %attempt.record.id, attempts = attempt.record.attempts, reason = message, "Funded start ended");
                return match attempt.refuse_before_provider(
                    pool, SystemClock::now_ms(), FailureCode::RunFailed, message,
                ).await {
                    Ok(()) => Ok(PendingStartDisposition::Settled),
                    Err(error) => settlement_failure(attempt.record, error),
                };
            }
            Err(FleetPrepareError::Setup(super::agent_controller::TurnStartError::CostApprovalRequired)) => {
                let code = FailureCode::CostApprovalRequired;
                return match attempt.refuse_before_provider(
                    pool, SystemClock::now_ms(), code, code.metadata().label,
                ).await {
                    Ok(()) => Ok(PendingStartDisposition::Settled),
                    Err(error) => settlement_failure(attempt.record, error),
                };
            }
            Err(FleetPrepareError::Setup(super::agent_controller::TurnStartError::CredentialUnavailable(message))) => {
                return match attempt.refuse_before_provider(
                    pool, SystemClock::now_ms(), FailureCode::RunCredentialsUnavailable, &message,
                ).await {
                    Ok(()) => Ok(PendingStartDisposition::Settled),
                    Err(error) => settlement_failure(attempt.record, error),
                };
            }
            Err(FleetPrepareError::Setup(super::agent_controller::TurnStartError::ModelUnavailable)) => {
                return Ok(defer_kickoff(attempt.record, "setup_model_unavailable"));
            }
            Err(FleetPrepareError::Setup(super::agent_controller::TurnStartError::CustomProviderUnavailable)) => {
                return Ok(defer_kickoff(attempt.record, "setup_custom_provider_unavailable"));
            }
            Err(FleetPrepareError::Setup(super::agent_controller::TurnStartError::ChatRouteUnavailable(_))) => {
                return Ok(defer_kickoff(attempt.record, "setup_chat_route_unavailable"));
            }
            Err(FleetPrepareError::Setup(error @ (
                super::agent_controller::TurnStartError::SpendingPolicyRequired(_)
                | super::agent_controller::TurnStartError::RunConfigurationInvalid(_)
            ))) => {
                let (code, message) = if let super::agent_controller::TurnStartError::RunConfigurationInvalid(message) = error {
                    (FailureCode::RunConfigurationInvalid, message)
                } else {
                    let code = FailureCode::ManualApprovalRequired;
                    (code, code.metadata().label)
                };
                return match attempt.refuse_before_provider(
                    pool, SystemClock::now_ms(), code, message,
                ).await {
                    Ok(()) => Ok(PendingStartDisposition::Settled),
                    Err(error) => settlement_failure(attempt.record, error),
                };
            }
            Err(FleetPrepareError::Setup(error)) => {
                let error = error.log_text();
                let FailureLabel { kind, status, sqlstate, transport } = failure_label(&error);
                tracing::warn!(
                    kind, status, sqlstate, transport,
                    pending_start_id = %attempt.record.id,
                    attempts = attempt.record.attempts,
                    reason = "nonretryable_setup_failure",
                    "Factory kickoff dispatch rejected"
                );
                return reject_nonretryable_setup(attempt, pool).await;
            }
            Err(FleetPrepareError::Provider(disposition)) => (TurnMeter::default(), disposition),
            Err(FleetPrepareError::Workspace(error)) => {
                tracing::warn!(%error, kickoff = %run.kickoff_id, "Could not prepare fleet workspace");
                return Ok(defer_kickoff(attempt.record, "workspace_prepare_failure"));
            }
            Err(FleetPrepareError::Ledger(error)) => {
                tracing::warn!(%error, kickoff = %run.kickoff_id, "Fleet turn execution failed");
                return Ok(defer_kickoff(attempt.record, "fleet_ledger_failure"));
            }
        };
        if let TurnDisposition::Deferred { available_at_ms } = &result {
            tracing::warn!(pending_start_id = %attempt.record.id, reason = "turn_deferred", "Factory kickoff deferred");
            return Ok(PendingStartDisposition::Defer {
                available_at_ms: *available_at_ms,
            });
        }
        let at = SystemClock::now_ms();
        let end = match result {
            TurnDisposition::Complete => metered_end(&meter, RunOutcome::Complete),
            TurnDisposition::Deferred { available_at_ms } => {
                tracing::warn!(pending_start_id = %attempt.record.id, reason = "turn_deferred", "Factory kickoff deferred");
                return Ok(PendingStartDisposition::Defer { available_at_ms });
            }
            TurnDisposition::Failed(error) => {
                let FailureLabel {
                    kind,
                    status,
                    sqlstate,
                    transport,
                } = failure_label(&error);
                tracing::warn!(kind, status, sqlstate, transport, kickoff = %run.kickoff_id, failure_class = ?meter.failure, "Factory provider turn failed");
                metered_end(&meter, RunOutcome::Error)
            }
            TurnDisposition::Cancelled => {
                tracing::warn!(kickoff = %run.kickoff_id, "Factory provider turn cancelled");
                metered_end(&meter, RunOutcome::Interrupted)
            }
            TurnDisposition::Unknown(error) => {
                let FailureLabel {
                    kind,
                    status,
                    sqlstate,
                    transport,
                } = failure_label(&error);
                tracing::warn!(kind, status, sqlstate, transport, kickoff = %run.kickoff_id, "Factory provider outcome is unknown");
                return match attempt
                    .settle_unconfirmed_provider(
                        pool,
                        at,
                        meter.interrupted,
                        // An uncertain fleet charge wraps the reason in its own text.
                        error
                            .contains(UNANSWERED_REQUEST)
                            .then_some(UNANSWERED_REQUEST),
                    )
                    .await
                {
                    Ok(Recovery::Complete(id)) => Ok(self.finish_kickoff(attempt, &id).await),
                    Ok(_) => Ok(PendingStartDisposition::Settled),
                    Err(error) => settlement_failure(attempt.record, error),
                };
            }
        };
        if let Err(error) = persist_kickoff_completion(attempt, pool, run, at, &end, &meter).await {
            return settlement_failure(attempt.record, error);
        }
        match self.resume_kickoff(attempt).await {
            Ok(Recovery::Complete(id)) => Ok(self.finish_kickoff(attempt, &id).await),
            Ok(Recovery::OlderComplete) => Ok(PendingStartDisposition::Complete),
            Ok(Recovery::Settled) => Ok(PendingStartDisposition::Settled),
            Ok(Recovery::Start) => Err(StartError::unknown("Kickoff receipt not found")),
            Err(error) => settlement_failure(attempt.record, error),
        }
    }
}

async fn reject_nonretryable_setup(
    attempt: &Attempt<'_>,
    pool: &PgPool,
) -> Result<PendingStartDisposition, StartError> {
    match attempt
        .refuse_before_provider(
            pool,
            SystemClock::now_ms(),
            FailureCode::RunConfigurationInvalid,
            "controller turn configuration unavailable",
        )
        .await
    {
        Ok(()) => Ok(PendingStartDisposition::Settled),
        Err(error) => settlement_failure(attempt.record, error),
    }
}

async fn refuse_build_repository(
    attempt: &Attempt<'_>,
    pool: &PgPool,
    reason: &str,
) -> Result<PendingStartDisposition, StartError> {
    match attempt
        .refuse_before_provider(
            pool,
            SystemClock::now_ms(),
            FailureCode::RunConfigurationInvalid,
            reason,
        )
        .await
    {
        Ok(()) => Ok(PendingStartDisposition::Settled),
        Err(error) => settlement_failure(attempt.record, error),
    }
}

fn settlement_failure(
    record: &PendingStart,
    error: kickoff_settlement::Error,
) -> Result<PendingStartDisposition, StartError> {
    match error {
        kickoff_settlement::Error::Runs(
            scarlett_runtime::pg::factory_open_runs::FactoryOpenRunsError::Station(reason),
        ) => match reason {
            scarlett_runtime::pg::station_flow::Refusal::SplitRequired => Err(StartError::failed(
                FailureCode::RunConfigurationInvalid,
                reason.to_string(),
            )),
            _ => {
                tracing::debug!(%reason, "Factory station deferred the kickoff");
                Ok(defer_kickoff(record, "station_admission"))
            }
        },
        kickoff_settlement::Error::OwnershipLost => Err(StartError::Stopped),
        kickoff_settlement::Error::PublicationConflict => Err(StartError::failed(
            FailureCode::PublicationConflict,
            error.to_string(),
        )),
        kickoff_settlement::Error::PublicationVerifierInactive => Err(StartError::failed(
            FailureCode::RunConfigurationInvalid,
            error.to_string(),
        )),
        kickoff_settlement::Error::Database(_)
        | kickoff_settlement::Error::PublicationUnreachable
        | kickoff_settlement::Error::ReceiptCommit(_)
        | kickoff_settlement::Error::Runs(_)
        | kickoff_settlement::Error::Audit(scarlett_runtime::events::EventError::Store(_)) => {
            tracing::warn!(%error, "Could not settle audited kickoff");
            Ok(defer_kickoff(record, "kickoff_settlement_failure"))
        }
        error => {
            // A kickoff that fails here used to settle in silence; name the
            // error so an operator can see why dispatch never reached the model.
            tracing::warn!(%error, "Kickoff settlement failed before the provider turn");
            Err(StartError::unknown(error.to_string()))
        }
    }
}

impl PendingHandler for Effects {
    fn changed(&self, project: &str) {
        self.feed.touch(project);
    }

    async fn run(
        &self,
        record: PendingStart,
        owner: &str,
    ) -> Result<PendingStartDisposition, StartError> {
        let pending_start_id = record.id.clone();
        let attempts = record.attempts;
        let result = self.run_pending(record, owner).await;
        if let Err(error) = &result {
            match error {
                StartError::Failed { code, .. } => tracing::warn!(
                    pending_start_id = %pending_start_id,
                    attempts,
                    failure_code = ?code,
                    reason = "handler_failed",
                    "Factory pending-start dispatch failed"
                ),
                StartError::Unknown(message) => {
                    // The text can quote foreign words, so it is reduced to its kind.
                    let FailureLabel {
                        kind,
                        status,
                        sqlstate,
                        transport,
                    } = failure_label(message);
                    tracing::warn!(
                        kind, status, sqlstate, transport,
                        pending_start_id = %pending_start_id,
                        attempts,
                        reason = "handler_unknown_failure",
                        "Factory pending-start dispatch failed"
                    );
                }
                StartError::Stopped => tracing::debug!(
                    pending_start_id = %pending_start_id,
                    attempts,
                    reason = "handler_stopped",
                    "Factory pending-start dispatch stopped"
                ),
            }
        }
        result
    }
}

impl Effects {
    async fn run_pending(
        &self,
        record: PendingStart,
        owner: &str,
    ) -> Result<PendingStartDisposition, StartError> {
        let attempt = Attempt {
            record: &record,
            owner,
        };
        match self.resume_kickoff(&attempt).await {
            Ok(Recovery::Complete(id)) => return Ok(self.finish_kickoff(&attempt, &id).await),
            Ok(Recovery::OlderComplete) => return Ok(PendingStartDisposition::Complete),
            Ok(Recovery::Settled) => return Ok(PendingStartDisposition::Settled),
            Ok(Recovery::Start) => {}
            Err(error) => return settlement_failure(&record, error),
        }
        // A start claimed only to settle its last run, or claimed just before
        // the pause, must not go on to begin a new one.
        if self.storage.dispatch_pause.refresh().await {
            return Ok(defer_kickoff(&record, "dispatch_paused"));
        }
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
            pool: self.storage.pool.clone(),
            owner_id: owner.to_owned(),
        };
        let active = store.active_binding(&record).await?.ok_or_else(|| {
            StartError::failed(
                FailureCode::SessionUnavailable,
                "Binding unavailable or revoked",
            )
        })?;
        if !trusted_binding(&active) {
            return Err(StartError::failed(
                FailureCode::RunUserUnauthenticated,
                "Invalid session owner",
            ));
        }
        self.launch_kickoff(&attempt, active, message).await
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
    WHERE (NOT $2 OR decision->>'type' = 'transition'
        OR EXISTS (
            SELECT 1 FROM projects p
            WHERE p.org_id = factory_deferred_decisions.org_id
              AND p.id::text = factory_deferred_decisions.factory_project_id
              AND (NULLIF(p.default_model_id,'') IS NOT NULL
                OR NULLIF(p.default_model_pack_id,'') IS NOT NULL
                OR CASE WHEN jsonb_typeof(p.model_packs)='array'
                  THEN jsonb_array_length(p.model_packs)>0 ELSE false END)
        ))
      AND approved_at IS NULL AND ($1::uuid IS NULL OR id > $1::uuid)
      AND NOT EXISTS (SELECT 1 FROM factory_pending_starts s
            WHERE s.org_id = factory_deferred_decisions.org_id
              AND s.factory_project_id = factory_deferred_decisions.factory_project_id
              AND s.kickoff_key = 'decision:' || factory_deferred_decisions.id::text || ':' || factory_deferred_decisions.delivery_generation::text)
      AND ((status IN ('pending', 'retry') AND available_at <= now())
        OR (status = 'leased' AND lease_expires_at <= now()))
      AND (decision->>'type' = 'invokeSkill'
        OR (decision->>'type' = 'transition' AND actor->>'type' NOT IN ('human','agent','system'))
        OR (decision->>'type' = 'sendMessage' AND decision->'untrustedPullRequestEvent' = 'true'::jsonb))
    ORDER BY id LIMIT 32";

const CLAIM_APPROVAL: &str = "UPDATE factory_deferred_decisions
    SET status = 'leased', attempts = attempts + 1, claim_generation = claim_generation + 1,
        lease_owner = $5::text || ':' || (attempts + 1)::text || ':' || delivery_generation::text
            || ':' || (claim_generation + 1)::text || ':' || gen_random_uuid()::text,
        lease_expires_at = now() + $6::bigint * interval '1 millisecond',
        last_error = NULL, failure_code = NULL, updated_at = date_trunc('milliseconds', now())
    WHERE id = $1::uuid AND xmin::text = $2 AND approved_at IS NULL
      AND org_id = $3 AND factory_project_id = $4
      AND NOT EXISTS (SELECT 1 FROM factory_pending_starts s
            WHERE s.org_id = $3 AND s.factory_project_id = $4
              AND s.kickoff_key = 'decision:' || factory_deferred_decisions.id::text || ':' || factory_deferred_decisions.delivery_generation::text)
    RETURNING lease_owner";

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
        let worker_id = uuid::Uuid::new_v4().to_string();
        let mut tx = pool.begin().await?;
        let owner = sqlx::query_scalar::<_, String>(CLAIM_APPROVAL)
            .bind(&row.id)
            .bind(&row.version)
            .bind(&row.org_id)
            .bind(&row.factory_project_id)
            .bind(&worker_id)
            .bind(LEASE_MS)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(owner) = owner else {
            continue;
        };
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
    let phase_decision = fbe_decision(decision);
    let target_phase_kind = phase_decision.and_then(|decision| match decision {
        PhaseDecision::Transition { board, stage } => {
            boards.get(board).and_then(|board| board.phase_kind(stage))
        }
        PhaseDecision::InvokeSkill { .. } => None,
    });
    let item = match item {
        Some(work_item_id) => {
            let card = decision_card(pool, org, project, work_item_id).await?;
            let facts = card_rule_facts(&card)?;
            let work_item = work_item_of(&card);
            Some(item_gate(
                &boards,
                &card,
                &work_item,
                &facts,
                phase_decision,
            ))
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

fn item_gate<'a>(
    boards: &'a Boards,
    card: &Value,
    work_item: &WorkItem,
    facts: &Map<String, Value>,
    phase_decision: Option<PhaseDecision<'_>>,
) -> ItemGate<'a> {
    let factory_authored = card
        .get("metadata")
        .and_then(|metadata| metadata.get("factoryAuthored"))
        == Some(&Value::Bool(true));
    let autonomy_armed = card
        .get("autonomyArmedAt")
        .is_some_and(|value| !value.is_null());
    let reviews_pull_request = has_pull_request(card);
    let pull_request_review_stage = match phase_decision {
        Some(PhaseDecision::Transition { board, .. }) => {
            boards.get(board).and_then(pull_request_review_phase)
        }
        Some(PhaseDecision::InvokeSkill { .. }) | None => None,
    };
    let starts_automatically = phase_decision.is_some_and(|decision| {
        starts_in_auto_phase(boards, work_item, decision, facts, &JsRuleEvaluator)
    });
    ItemGate {
        factory_authored,
        autonomy_armed,
        pull_request_review_stage,
        reviews_pull_request,
        starts_in_auto_phase: starts_automatically,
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

pub(super) async fn plan_auto_approved(
    pool: &PgPool,
    org: &str,
    project: &str,
    card: &str,
) -> Result<bool, DispatchError> {
    let boards = decision_boards(pool, org, project).await?;
    let card = decision_card(pool, org, project, card).await?;
    let facts = card_rule_facts(&card)?;
    let tool = auto_approved_exit_tool(&boards, &work_item_of(&card), &facts, &JsRuleEvaluator);
    Ok(tool == Some("submit_plan"))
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
#[path = "dispatch-registration-tests.rs"]
mod decision_registration_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn router_owned_registry_stays_live_until_explicit_shutdown() -> Result<(), DispatchError>
    {
        use futures_util::FutureExt;

        let storage = super::super::agent_controller::test_support::storage_at(
            "postgres://localhost/scarlett_test",
        );
        let (_external_shutdown, shutdown) = watch::channel(false);
        let runtime = Runtime::new(storage.pool.clone(), shutdown);
        let mut observed = runtime.registry.shutdown_receiver();
        let controller_shutdown = runtime.controller_shutdown();
        let router = super::super::router::router(
            storage,
            Arc::new(Feed::default()),
            Arc::new(Notify::new()),
            super::super::original::Original::Disabled,
            runtime,
        );

        assert!(observed.changed().now_or_never().is_none());
        controller_shutdown.send_replace(true);
        observed.changed().await?;
        assert!(*observed.borrow());
        drop(controller_shutdown);
        drop(router);
        assert!(matches!(observed.changed().now_or_never(), Some(Err(_))));
        Ok(())
    }

    #[tokio::test]
    async fn dispatch_drain_runs_before_supervisor_exit_and_finishes_after_it()
    -> Result<(), DispatchError> {
        let (drain_started, started) = tokio::sync::oneshot::channel();
        let mut drained_after_stop = false;
        let settled = tokio::time::timeout(
            Duration::from_secs(1),
            supervise_with_drain(
                async {
                    started.await?;
                    Ok::<_, tokio::sync::oneshot::error::RecvError>(17)
                },
                |mut stop| {
                    let drained_after_stop = &mut drained_after_stop;
                    async move {
                        assert!(!*stop.borrow());
                        drain_started.send(()).expect("supervisor still running");
                        stop.wait_for(|stopped| *stopped)
                            .await
                            .expect("supervisor signalled drain shutdown");
                        *drained_after_stop = true;
                    }
                },
            ),
        )
        .await??;
        assert_eq!(settled, 17);
        assert!(drained_after_stop);
        Ok(())
    }

    #[test]
    fn an_unknown_start_failure_is_logged_by_its_cause() {
        let record = PendingStart {
            id: "p".into(),
            org_id: "o".into(),
            factory_project_id: "f".into(),
            binding_id: "b".into(),
            message: None,
            kickoff_key: "k".into(),
            attempts: 1,
        };
        let settled = |error| match settlement_failure(&record, error) {
            Err(StartError::Unknown(message)) => message,
            other => panic!("{other:?}"),
        };
        for (message, kind) in [
            (
                settled(kickoff_settlement::Error::Unsettled),
                "Kickoff attempt is already in progress",
            ),
            (
                settled(scarlett_runtime::events::EventError::InvalidReceipt("sk-x".into()).into()),
                "invalid completion receipt",
            ),
            (
                super::super::agent_controller::FleetPreflightError::MissingRoute
                    .to_string(),
                "configured fleet project has no route",
            ),
            (
                scarlett_runtime::fleet_turn_lease::TurnLeaseError::SupervisorStopped.to_string(),
                "turn lease supervisor stopped",
            ),
        ] {
            assert_eq!(failure_label(&message).kind, kind);
        }
        let StartError::Unknown(message) = storage_error(sqlx::Error::PoolTimedOut) else {
            panic!("a storage failure has an unknown end");
        };
        assert_eq!(failure_label(&message).kind, "database pool timed out");
    }

    #[test]
    fn dropped_parent_dispatcher_guard_signals_child_watch() {
        let (sender, receiver) = watch::channel(false);
        drop(super::super::dispatch_supervisor::ShutdownDispatcherOnDrop(sender));
        assert!(*receiver.borrow());
    }

    #[tokio::test]
    async fn dropping_dispatcher_future_signals_controller_shutdown() -> Result<(), DispatchError> {
        let storage = super::super::agent_controller::test_support::storage_at(
            "postgres://localhost/scarlett_test",
        );
        let (_external_shutdown, shutdown) = watch::channel(false);
        let runtime = Runtime::new(storage.pool.clone(), shutdown.clone());
        let mut observed = runtime.registry.shutdown_receiver();
        let run = runtime.run(storage, Arc::new(Feed::default()), shutdown);
        drop(run);

        observed.changed().await?;
        assert!(*observed.borrow());
        Ok(())
    }

    #[test]
    fn metered_end_keeps_usage_and_classes_only_errors() {
        let mut meter = TurnMeter::default();
        assert_eq!(
            metered_end(&meter, RunOutcome::Complete),
            RunEnd {
                outcome: RunOutcome::Complete,
                failure: None,
                model: None,
                usage: None,
                allowance_spent: false,
            }
        );
        meter.model = Some("openai/gpt-5".to_owned());
        meter.add(&serde_json::json!({"total_tokens": 40, "cost_usd": 0.5}));
        meter.add(&serde_json::json!({"total_tokens": 2, "cost_usd": 0.25}));
        let end = metered_end(&meter, RunOutcome::Complete);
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
            metered_end(&meter, RunOutcome::Complete).usage,
            Some(Usage {
                tokens: Some(43),
                cost_usd: None,
            })
        );
        meter.failure = Some(scarlett_core::failure::FailureClass::EnvFailure);
        assert_eq!(metered_end(&meter, RunOutcome::Complete).failure, None);
        let failed = metered_end(&meter, RunOutcome::Error);
        assert_eq!(failed.outcome, RunOutcome::Error);
        assert_eq!(failed.failure, meter.failure);
        meter.interrupted = true;
        let stopped = metered_end(&meter, RunOutcome::Error);
        assert_eq!(stopped.outcome, RunOutcome::Interrupted);
        assert_eq!(stopped.failure, None);
        assert!(stopped.check().is_ok());

        meter.interrupted = false;
        let cancelled = metered_end(&meter, RunOutcome::Interrupted);
        assert_eq!(cancelled.outcome, RunOutcome::Interrupted);
        assert_eq!(cancelled.failure, None);
        assert_eq!(cancelled.model, Some("openai/gpt-5"));
        assert_eq!(
            cancelled.usage,
            Some(Usage {
                tokens: Some(43),
                cost_usd: None
            })
        );
        assert!(cancelled.check().is_ok());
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
            FROM (VALUES ('ordinary'), ('untrusted'), ('approved'), ('held'), ('registered')) cases(name)"#)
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
        sqlx::query("INSERT INTO factory_pending_starts
            (id, org_id, factory_project_id, binding_id, kickoff_key, message, status,
             attempts, available_at, created_at, updated_at)
            SELECT gen_random_uuid(), org_id, factory_project_id, 'b1',
                   'decision:' || id::text || ':0', 'already delivered', 'sent', 1, now(), now(), now()
            FROM factory_deferred_decisions WHERE idempotency_key='registered'")
            .execute(&pool).await?;
        let feed = Arc::new(Feed::default());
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
                ("registered".into(), "pending".into(), 0),
                ("untrusted".into(), "proposed".into(), 0),
            ]
        );
        sqlx::query(
            "UPDATE factory_deferred_decisions SET work_item_id='card'
                    WHERE idempotency_key='registered'",
        )
        .execute(&pool)
        .await?;
        let (_, shutdown) = watch::channel(false);
        let effects = Effects {
            runtime: Runtime::new(pool.clone(), shutdown),
            storage: super::super::agent_controller::test_support::storage_at(
                &database.url(),
            ),
            feed,
            owner: "test".to_owned(),
        };
        let now = SystemClock::now_ms();
        let claim = scarlett_runtime::pg::factory_dispatch_leases::DecisionClaim {
            lease: LeaseClaim {
                owner_id: "test",
                now_ms: now,
                lease_expires_at_ms: now + LEASE_MS,
                limit: 1,
            },
            lane: None,
        };
        let row = scarlett_runtime::pg::factory_dispatch_leases::claim_supported_decisions(
            &pool, claim, Some("local"),
        )
        .await?
        .pop()
        .ok_or("registered decision not claimed")?;
        assert_eq!(row.idempotency_key, "registered");
        let outcome = dispatch_decision(
            &PgDecisionStore { pool: &pool },
            &effects,
            &row,
            DispatchAttempt {
                owner_id: row
                    .lease_owner
                    .as_deref()
                    .ok_or("registered decision has no owner")?,
                cycle_now_ms: now,
                clock: &SystemClock,
                lease_ms: LEASE_MS,
            },
        )
        .await
        .map_err(|error| format!("{error:?}"))?;
        assert!(matches!(
            outcome,
            scarlett_runtime::pg::factory_dispatch_settle::Outcome::Completed
        ));
        let state: (String, i32) = sqlx::query_as(
            "SELECT status, delivery_generation FROM factory_deferred_decisions WHERE id=$1::uuid",
        )
        .bind(row.id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(state, ("succeeded".to_owned(), 0));
        Ok(())
    }
}
