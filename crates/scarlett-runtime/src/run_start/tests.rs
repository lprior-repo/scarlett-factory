use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use scarlett_core::contracts::factory_dispatch_errors::{FailureCode, is_terminal_failure};
use serde_json::json;

use crate::run_start::StartError;
use crate::run_start::kickoff::{KickoffRecord, run_kickoff};
use crate::run_start::pending_start::{
    ActiveBinding, PendingFailure, PendingStart, PendingStartStore, RunEffects, RunEndFailure,
    RunStart, dispatch_pending_start,
};
use crate::run_start::run_watch::{
    self, RunWatch, WatchConfig, is_permanent_provider_rejection, run_error_failure,
};
use crate::run_start::session::{
    AutoApproving, EndReason, KickoffSignal, Owner, RunBinding, RunError, RunHost, SendError,
    SessionContext, SessionSource, SignalAccepted, SignalAction, WatchEvent,
};
use scarlett_core::request_context::{ContextInput, factory_request_context};

fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

#[derive(Default)]
struct FakeHost {
    now: i64,
    events: VecDeque<(i64, WatchEvent)>,
    active: bool,
    sends: VecDeque<Result<Option<SignalAccepted>, SendError>>,
    accepted_signals: Vec<KickoffSignal>,
    lose_next_ack_after_acceptance: bool,
    wake_output_error: Option<String>,
    stop: bool,
    log: Vec<String>,
    context: SessionContext,
}

impl RunHost for FakeHost {
    fn now_ms(&self) -> i64 {
        self.now
    }

    fn session_context(&self) -> SessionContext {
        self.context.clone()
    }

    async fn next_event(&mut self, within_ms: u64) -> Option<WatchEvent> {
        let within = i64::try_from(within_ms).unwrap_or(i64::MAX);
        if let Some(&(at, _)) = self.events.front()
            && at <= self.now.saturating_add(within)
        {
            let (at, event) = self.events.pop_front()?;
            self.now = self.now.max(at);
            return Some(event);
        }
        self.now = self.now.saturating_add(within);
        None
    }

    fn run_still_active(&self) -> bool {
        self.active
    }

    async fn clear_stop_request(&mut self) -> Result<(), StartError> {
        self.log.push("clear".into());
        Ok(())
    }

    async fn send_notification(
        &mut self,
        signal: &KickoffSignal,
    ) -> Result<Option<SignalAccepted>, SendError> {
        self.log.push(format!("send:{}", signal.dedupe_key));
        if self.accepted_signals.iter().any(|accepted| {
            accepted.source_id == signal.source_id && accepted.dedupe_key == signal.dedupe_key
        }) {
            return Ok(accepted(SignalAction::Wake, true));
        }
        if self.lose_next_ack_after_acceptance {
            self.lose_next_ack_after_acceptance = false;
            self.accepted_signals.push(signal.clone());
            return Err(SendError::Raw("acknowledgement unavailable".into()));
        }
        let result = self
            .sends
            .pop_front()
            .unwrap_or_else(|| Err(SendError::Raw("no scripted send".into())));
        if matches!(result, Ok(Some(_))) {
            self.accepted_signals.push(signal.clone());
        }
        result
    }

    async fn consume_wake_output(&mut self) -> Result<(), String> {
        self.log.push("consume".into());
        match self.wake_output_error.clone() {
            Some(message) => Err(message),
            None => Ok(()),
        }
    }

    async fn stop_requested(&mut self) -> bool {
        self.stop
    }

    async fn respond_approved(
        &mut self,
        tool_call_id: &str,
        _request_context: &serde_json::Value,
    ) -> Result<(), StartError> {
        self.log.push(format!("respond:{tool_call_id}"));
        Ok(())
    }

    fn auto_approving(&mut self, change: AutoApproving) {
        self.log.push(format!("auto:{change:?}"));
    }

    fn abort(&mut self) {
        self.log.push("abort".into());
    }

    async fn sleep_ms(&mut self, ms: u64) {
        self.now = self
            .now
            .saturating_add(i64::try_from(ms).unwrap_or(i64::MAX));
        self.log.push(format!("sleep:{ms}"));
    }
}

fn exit_watch(timeout_ms: u64) -> RunWatch {
    RunWatch::new(WatchConfig {
        label: "Factory kickoff run".into(),
        timeout_ms,
        auto_approved_tool: Some("exit".into()),
    })
}

fn suspended(call: &str) -> WatchEvent {
    WatchEvent::ToolSuspended {
        tool_name: "exit".into(),
        tool_call_id: call.into(),
    }
}

fn end() -> WatchEvent {
    WatchEvent::AgentEnd(EndReason::Other("stop".into()))
}

fn accepted(action: SignalAction, has_output: bool) -> Option<SignalAccepted> {
    Some(SignalAccepted { action, has_output })
}

fn claimed() -> WatchEvent {
    WatchEvent::Error(Some(RunError {
        message: "already claimed".into(),
        id: Some("AGENT_RESUME_ALREADY_CLAIMED".into()),
        http_status: None,
        provider_auth: false,
    }))
}

#[test]
fn lost_kickoff_ack_retries_with_the_same_delivery_identity_before_recording_start() {
    let record = KickoffRecord {
        id: "pending-1".into(),
        message: "Start the work".into(),
        kickoff_key: "K".into(),
        attempts: 2,
    };
    let mut host = FakeHost {
        lose_next_ack_after_acceptance: true,
        events: VecDeque::from([(5, end())]),
        ..FakeHost::default()
    };
    let starts = RefCell::new(Vec::new());
    let context = serde_json::Value::Null;
    let mut first_watch = exit_watch(1_000_000);

    assert_eq!(
        run(run_kickoff(
            &mut host,
            &mut first_watch,
            &record,
            &context,
            async |_, _, kickoff_id| {
                starts.borrow_mut().push(kickoff_id.to_owned());
                Ok(())
            },
        )),
        Err(StartError::failed(
            FailureCode::NotificationDeliveryFailed,
            "Factory notification delivery failed: acknowledgement unavailable",
        ))
    );
    assert!(starts.borrow().is_empty());

    let mut retry_watch = exit_watch(1_000_000);
    assert_eq!(
        run(run_kickoff(
            &mut host,
            &mut retry_watch,
            &record,
            &context,
            async |_, _, kickoff_id| {
                starts.borrow_mut().push(kickoff_id.to_owned());
                Ok(())
            },
        )),
        Ok(Ok(()))
    );
    assert_eq!(&*starts.borrow(), &["factory-kickoff:K:2"]);
    assert_eq!(host.accepted_signals.len(), 1);
    assert_eq!(host.accepted_signals[0].source_id, "pending-1");
    assert_eq!(host.accepted_signals[0].dedupe_key, "factory-kickoff:K");
    assert_eq!(
        host.log,
        [
            "clear",
            "send:factory-kickoff:K",
            "clear",
            "send:factory-kickoff:K",
            "consume",
        ]
    );
}

#[test]
fn settle_approves_the_exit_tool_then_observes_the_end() {
    let mut host = FakeHost {
        events: VecDeque::from([(1, suspended("c0")), (2, end()), (3, end())]),
        ..FakeHost::default()
    };
    let mut watch = exit_watch(1_000_000);
    assert_eq!(
        run(run_watch::settle(
            &mut host,
            &mut watch,
            &serde_json::Value::Null
        )),
        Ok(())
    );
    assert_eq!(
        host.log,
        ["auto:Add(\"c0\")", "respond:c0", "auto:Remove(\"c0\")",]
    );
}

#[test]
fn settle_stops_the_run_after_three_plan_approvals() {
    let events = (0..4).flat_map(|i| {
        let at = 2 * i64::from(i);
        [(at + 1, suspended(&format!("c{i}"))), (at + 2, end())]
    });
    let mut host = FakeHost {
        events: events.collect(),
        ..FakeHost::default()
    };
    let mut watch = exit_watch(1_000_000);
    assert_eq!(
        run(run_watch::settle(
            &mut host,
            &mut watch,
            &serde_json::Value::Null
        )),
        Err(StartError::failed(
            FailureCode::PlanApprovalLimit,
            "Factory kickoff run resubmitted its plan more than 3 times and was stopped.",
        ))
    );
    assert!(host.log.contains(&"abort".to_owned()));
    assert!(!host.log.contains(&"respond:c3".to_owned()));
}

#[test]
fn claimed_resume_backs_off_then_completes() {
    let mut host = FakeHost {
        events: VecDeque::from([(1, suspended("c0")), (2, end()), (2, claimed()), (3, end())]),
        ..FakeHost::default()
    };
    let mut watch = exit_watch(1_000_000);
    assert_eq!(
        run(run_watch::settle(
            &mut host,
            &mut watch,
            &serde_json::Value::Null
        )),
        Ok(())
    );
    assert_eq!(
        host.log,
        [
            "auto:Add(\"c0\")",
            "respond:c0",
            "sleep:500",
            "respond:c0",
            "auto:Remove(\"c0\")",
        ]
    );
}

#[test]
fn unknown_and_cancelled_ends_are_not_terminal() {
    let mut host = FakeHost {
        events: VecDeque::from([
            (1, WatchEvent::AgentEnd(EndReason::Other("unknown".into()))),
            (
                2,
                WatchEvent::AgentEnd(EndReason::Other("cancelled".into())),
            ),
            (3, end()),
        ]),
        ..FakeHost::default()
    };
    let mut watch = exit_watch(1_000);

    assert_eq!(run(run_watch::wait(&mut host, &mut watch)), Ok(true));
    assert_eq!(watch.end_reason(), Some(&EndReason::Other("stop".into())));
    assert_eq!(host.now, 3);
}

#[test]
fn stale_terminal_events_do_not_overwrite_the_first_real_end() {
    let mut host = FakeHost {
        events: VecDeque::from([
            (1, end()),
            (2, WatchEvent::AgentEnd(EndReason::Other("unknown".into()))),
            (
                3,
                WatchEvent::AgentEnd(EndReason::Other("cancelled".into())),
            ),
        ]),
        ..FakeHost::default()
    };
    let mut watch = exit_watch(1_000);

    assert_eq!(run(run_watch::wait(&mut host, &mut watch)), Ok(true));
    assert_eq!(watch.end_reason(), Some(&EndReason::Other("stop".into())));
    assert_eq!(host.now, 1);
}

#[test]
fn delayed_old_generation_ends_cannot_turn_a_failed_winner_into_success() {
    let mut host = FakeHost {
        events: VecDeque::from([
            (1, suspended("c0")),
            (2, end()),
            (2, WatchEvent::AgentStart),
            (
                2,
                WatchEvent::Error(Some(RunError {
                    message: "new winner failed".into(),
                    id: None,
                    http_status: None,
                    provider_auth: false,
                })),
            ),
            (2, WatchEvent::AgentEnd(EndReason::Error)),
            (2, WatchEvent::AgentEnd(EndReason::Other("unknown".into()))),
            (
                2,
                WatchEvent::AgentEnd(EndReason::Other("cancelled".into())),
            ),
        ]),
        ..FakeHost::default()
    };
    let mut watch = exit_watch(1_000);

    assert_eq!(
        run(run_watch::settle(
            &mut host,
            &mut watch,
            &serde_json::Value::Null
        )),
        Err(StartError::Failed {
            code: FailureCode::RunFailed,
            message: "Factory kickoff run ended in error: new winner failed".into(),
            ended_in_error: true,
        })
    );
}

#[test]
fn run_still_active_past_timeout_is_overdue() {
    let mut host = FakeHost {
        active: true,
        ..FakeHost::default()
    };
    let mut watch = exit_watch(2 * 3_600_000);
    assert_eq!(
        run(run_watch::wait(&mut host, &mut watch)),
        Err(StartError::failed(
            FailureCode::RunOverdue,
            "Factory kickoff run is still in flight after 2 hours and needs a person.",
        ))
    );
}

#[test]
fn permanent_provider_rejections_are_only_the_conservative_set() {
    assert!(is_permanent_provider_rejection(
        "request failed: HTTP 400 Bad Request"
    ));
    assert!(is_permanent_provider_rejection("status code: 400"));
    assert!(is_permanent_provider_rejection("model not supported here"));
    assert!(is_permanent_provider_rejection("invalid model id"));
    assert!(!is_permanent_provider_rejection(
        "rate limit exceeded (429)"
    ));
    assert!(!is_permanent_provider_rejection("request timed out"));
    assert!(!is_permanent_provider_rejection("upstream 503"));
}

#[test]
fn run_error_failure_classifies_credentials_and_users() {
    let plain = |message: &str| RunError {
        message: message.into(),
        id: None,
        http_status: None,
        provider_auth: false,
    };
    assert_eq!(
        run_error_failure("Run", None),
        StartError::Failed {
            code: FailureCode::RunFailed,
            message: "Run ended in error.".into(),
            ended_in_error: true,
        }
    );
    assert_eq!(
        run_error_failure("Run", Some(&plain("boom"))),
        StartError::Failed {
            code: FailureCode::RunFailed,
            message: "Run ended in error: boom".into(),
            ended_in_error: true,
        }
    );
    let unauthorized = RunError {
        http_status: Some(401),
        ..plain("upstream rejected")
    };
    assert!(matches!(
        run_error_failure("Run", Some(&unauthorized)),
        StartError::Failed {
            code: FailureCode::RunCredentialsUnavailable,
            ..
        }
    ));
    let no_user = plain(
        "Tenant model credential policy could not be resolved: the request has no authenticated user",
    );
    assert!(matches!(
        run_error_failure("Run", Some(&no_user)),
        StartError::Failed {
            code: FailureCode::RunUserUnauthenticated,
            ..
        }
    ));
}

#[test]
fn request_context_carries_user_and_controller_fields() {
    let workspace = json!({ "root": "/work" });
    let context = factory_request_context(&ContextInput {
        user_id: "u1",
        org_id: "o1",
        session_id: "s1",
        thread_id: "t1",
        resource_id: "r1",
        state: json!({ "a": 1 }),
        identity_id: "id1",
        owner_id: "owner1",
        model_id: None,
        workspace: workspace.clone(),
    });
    assert_eq!(
        context,
        json!({
            "user": { "workosId": "u1", "organizationId": "o1" },
            "controller": {
                "state": { "a": 1 },
                "sessionId": "s1",
                "threadId": "t1",
                "resourceId": "r1",
                "session": { "id": "id1", "ownerId": "owner1", "modelId": "" },
                "workspace": workspace,
            },
        })
    );
}

fn active() -> ActiveBinding {
    ActiveBinding {
        run: RunBinding {
            id: "bind1".into(),
            thread_id: "t1".into(),
            session_id: "s1".into(),
            resource_id: "r1".into(),
        },
        org_id: "org1".into(),
        factory_project_id: "proj1".into(),
        work_item_id: "w1".into(),
        role: "builder".into(),
        title: Some("Title".into()),
        started_by: Some("u1".into()),
    }
}

fn pending(message: Option<&str>) -> PendingStart {
    PendingStart {
        id: "p1".into(),
        org_id: "org1".into(),
        factory_project_id: "proj1".into(),
        binding_id: "bind1".into(),
        message: message.map(Into::into),
        kickoff_key: "K".into(),
        attempts: 2,
    }
}

#[derive(Default)]
struct FakeStore {
    binding: Option<ActiveBinding>,
    lease_lost: bool,
    renewal_failure: Option<String>,
    log: Vec<&'static str>,
    failure: Option<PendingFailure>,
}

impl PendingStartStore for FakeStore {
    async fn active_binding(
        &mut self,
        _record: &PendingStart,
    ) -> Result<Option<ActiveBinding>, StartError> {
        self.log.push("lookup");
        Ok(self.binding.clone())
    }

    async fn auto_approved_tool(
        &mut self,
        _binding: &ActiveBinding,
    ) -> Result<Option<String>, StartError> {
        Ok(None)
    }

    fn take_renewal_failure(&mut self) -> Option<String> {
        self.renewal_failure.take()
    }

    async fn complete(&mut self, _record: &PendingStart) -> Result<bool, StartError> {
        self.log.push("complete");
        Ok(!self.lease_lost)
    }

    async fn fail(
        &mut self,
        _record: &PendingStart,
        failure: PendingFailure,
    ) -> Result<(), StartError> {
        self.log.push("fail");
        self.failure = Some(failure);
        Ok(())
    }
}

#[derive(Default)]
struct FakeEffects {
    starts: Vec<String>,
    reports: Vec<RunEndFailure>,
}

impl RunEffects for FakeEffects {
    async fn record_run_start<H: RunHost>(
        &mut self,
        _host: &mut H,
        start: &RunStart<'_>,
    ) -> Result<(), StartError> {
        self.starts.push(start.kickoff_id.clone());
        Ok(())
    }

    fn report_run_end(&mut self, failure: RunEndFailure) {
        self.reports.push(failure);
    }
}

#[derive(Default)]
struct FakeSessions {
    host: Option<FakeHost>,
    primed: Vec<String>,
}

impl SessionSource for FakeSessions {
    type Session = FakeHost;

    async fn prime_credentials(&mut self, owner: &Owner) -> Result<(), StartError> {
        self.primed.push(owner.user_id.clone());
        Ok(())
    }

    async fn require_session(
        &mut self,
        _binding: &RunBinding,
        _owner: &Owner,
    ) -> Result<FakeHost, StartError> {
        self.host
            .take()
            .ok_or_else(|| StartError::failed(FailureCode::SessionUnavailable, "no live session"))
    }
}

fn sessions_with(host: FakeHost) -> FakeSessions {
    FakeSessions {
        host: Some(host),
        primed: Vec::new(),
    }
}

fn dispatch(
    store: &mut FakeStore,
    effects: &mut FakeEffects,
    sessions: &mut FakeSessions,
    record: &PendingStart,
) -> Result<(), StartError> {
    run(dispatch_pending_start(
        store, effects, sessions, record, 1_000, 7_200_000,
    ))
}

fn pending_failure(
    available_at_ms: i64,
    last_error: &str,
    failure_code: FailureCode,
) -> PendingFailure {
    PendingFailure {
        available_at_ms,
        last_error: last_error.into(),
        failure_code,
        terminal: is_terminal_failure(2, failure_code),
    }
}

#[test]
fn clean_run_completes_the_start_without_failure() {
    let mut store = FakeStore {
        binding: Some(active()),
        ..FakeStore::default()
    };
    let mut effects = FakeEffects::default();
    let mut sessions = sessions_with(FakeHost {
        events: VecDeque::from([(5, end())]),
        sends: VecDeque::from([Ok(accepted(SignalAction::Wake, true))]),
        ..FakeHost::default()
    });
    assert_eq!(
        dispatch(
            &mut store,
            &mut effects,
            &mut sessions,
            &pending(Some("go"))
        ),
        Ok(())
    );
    assert_eq!(store.log, ["lookup", "complete"]);
    assert_eq!(store.failure, None);
    assert_eq!(effects.starts, ["factory-kickoff:K:2"]);
    assert!(effects.reports.is_empty());
    assert_eq!(sessions.primed, ["u1"]);
}

#[test]
fn message_less_start_completes_without_a_lookup() {
    let mut store = FakeStore::default();
    let mut effects = FakeEffects::default();
    let mut sessions = sessions_with(FakeHost::default());
    assert_eq!(
        dispatch(&mut store, &mut effects, &mut sessions, &pending(None)),
        Ok(())
    );
    assert_eq!(store.log, ["complete"]);
    assert!(effects.starts.is_empty());
    assert!(sessions.primed.is_empty());
}

#[test]
fn missing_binding_fails_as_session_unavailable_for_retry() {
    let mut store = FakeStore::default();
    let mut effects = FakeEffects::default();
    let mut sessions = sessions_with(FakeHost::default());
    assert_eq!(
        dispatch(
            &mut store,
            &mut effects,
            &mut sessions,
            &pending(Some("go"))
        ),
        Ok(())
    );
    assert_eq!(store.log, ["lookup", "fail"]);
    assert_eq!(
        store.failure,
        Some(pending_failure(
            3_000,
            "Prepared Factory binding is unavailable or revoked.",
            FailureCode::SessionUnavailable,
        ))
    );
}

#[test]
fn binding_without_an_owner_fails_as_unknown() {
    let mut store = FakeStore {
        binding: Some(ActiveBinding {
            started_by: None,
            ..active()
        }),
        ..FakeStore::default()
    };
    let mut effects = FakeEffects::default();
    let mut sessions = sessions_with(FakeHost::default());
    assert_eq!(
        dispatch(
            &mut store,
            &mut effects,
            &mut sessions,
            &pending(Some("go"))
        ),
        Ok(())
    );
    assert_eq!(store.log, ["lookup", "fail"]);
    assert!(sessions.primed.is_empty());
    assert_eq!(
        store.failure,
        Some(pending_failure(
            3_000,
            "Factory binding bind1 has no authenticated session owner.",
            FailureCode::Unknown,
        ))
    );
}

#[test]
fn stop_requested_mid_run_completes_without_failure_or_run_record() {
    let mut store = FakeStore {
        binding: Some(active()),
        ..FakeStore::default()
    };
    let mut effects = FakeEffects::default();
    let mut sessions = sessions_with(FakeHost {
        stop: true,
        events: VecDeque::from([(5, end())]),
        sends: VecDeque::from([Ok(accepted(SignalAction::Deliver, false))]),
        ..FakeHost::default()
    });
    assert_eq!(
        dispatch(
            &mut store,
            &mut effects,
            &mut sessions,
            &pending(Some("go"))
        ),
        Ok(())
    );
    assert_eq!(store.log, ["lookup", "complete"]);
    assert_eq!(store.failure, None);
    assert!(effects.starts.is_empty());
    assert!(effects.reports.is_empty());
}

#[test]
fn lease_lost_at_completion_fails_for_retry() {
    let mut store = FakeStore {
        binding: Some(active()),
        lease_lost: true,
        ..FakeStore::default()
    };
    let mut effects = FakeEffects::default();
    let mut sessions = sessions_with(FakeHost {
        events: VecDeque::from([(5, end())]),
        sends: VecDeque::from([Ok(accepted(SignalAction::Wake, true))]),
        ..FakeHost::default()
    });
    assert_eq!(
        dispatch(
            &mut store,
            &mut effects,
            &mut sessions,
            &pending(Some("go"))
        ),
        Ok(())
    );
    assert_eq!(store.log, ["lookup", "complete", "fail"]);
    assert_eq!(
        store.failure,
        Some(pending_failure(
            3_000,
            "Factory kickoff lease was lost before completion.",
            FailureCode::Unknown,
        ))
    );
}

#[test]
fn renewal_failure_fails_even_after_the_run_record() {
    let mut store = FakeStore {
        binding: Some(active()),
        renewal_failure: Some("Factory dispatch lease was lost during execution.".into()),
        ..FakeStore::default()
    };
    let mut effects = FakeEffects::default();
    let mut sessions = sessions_with(FakeHost {
        events: VecDeque::from([(5, end())]),
        sends: VecDeque::from([Ok(accepted(SignalAction::Wake, true))]),
        ..FakeHost::default()
    });
    assert_eq!(
        dispatch(
            &mut store,
            &mut effects,
            &mut sessions,
            &pending(Some("go"))
        ),
        Ok(())
    );
    assert_eq!(store.log, ["lookup", "fail"]);
    assert_eq!(effects.starts, ["factory-kickoff:K:2"]);
    assert_eq!(
        store.failure,
        Some(pending_failure(
            3_000,
            "Factory dispatch lease was lost during execution.",
            FailureCode::Unknown,
        ))
    );
}

#[test]
fn raw_send_failure_is_sanitized_before_it_is_stored() {
    let mut store = FakeStore {
        binding: Some(active()),
        ..FakeStore::default()
    };
    let mut effects = FakeEffects::default();
    let mut sessions = sessions_with(FakeHost {
        sends: VecDeque::from([Err(SendError::Raw("token sk-abcdef123456 rejected".into()))]),
        ..FakeHost::default()
    });
    assert_eq!(
        dispatch(
            &mut store,
            &mut effects,
            &mut sessions,
            &pending(Some("go"))
        ),
        Ok(())
    );
    assert_eq!(
        store.failure.as_ref().map(|f| f.failure_code),
        Some(FailureCode::NotificationDeliveryFailed)
    );
    assert!(store.failure.as_ref().is_some_and(|f| {
        !f.last_error.contains("sk-abcdef123456")
            && f.last_error
                .starts_with("Factory notification delivery failed")
    }));
}

#[test]
fn overdue_run_at_settle_is_reported_once_and_marked_terminal() {
    let overdue = "Factory kickoff run is still in flight after 2 hours and needs a person.";
    let mut store = FakeStore {
        binding: Some(active()),
        ..FakeStore::default()
    };
    let mut effects = FakeEffects::default();
    let mut sessions = sessions_with(FakeHost {
        active: true,
        sends: VecDeque::from([Ok(accepted(SignalAction::Wake, true))]),
        ..FakeHost::default()
    });
    let mut record = pending(Some("go"));
    record.attempts = 100;
    assert_eq!(
        dispatch(&mut store, &mut effects, &mut sessions, &record),
        Ok(())
    );
    assert_eq!(
        store.failure,
        Some(PendingFailure {
            available_at_ms: 61_000,
            last_error: overdue.into(),
            failure_code: FailureCode::RunOverdue,
            terminal: true,
        })
    );
    assert_eq!(effects.starts, ["factory-kickoff:K:100"]);
    assert_eq!(
        effects.reports,
        [RunEndFailure {
            binding: active(),
            started_by: "u1".into(),
            since_ms: 0,
            failure_code: FailureCode::RunOverdue,
            reason: overdue.into(),
        }]
    );
}
