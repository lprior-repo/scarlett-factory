//! Replays of the `watchRun` and kickoff paths against a deterministic host. The clock only moves when
//! the code under test waits or sleeps, so every ordering below is fixed by the event script.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use mastra_contracts::factory_dispatch_errors::FailureCode;
use serde_json::json;

use crate::StartError;
use crate::kickoff::{
    KickoffRecord, classify_delivery, initial_dedupe_key, kickoff_run_id, retry_dedupe_key,
    run_kickoff,
};
use crate::request_context::{ContextInput, factory_request_context};
use crate::run_watch::{
    self, RunWatch, WatchConfig, is_permanent_provider_rejection, run_error_failure,
};
use crate::session::{
    AutoApproving, EndReason, KickoffSignal, RunError, RunHost, SendError, SignalAccepted,
    SignalAction, WatchEvent,
};

/// The fake's futures never pend, so one poll resolves each; the loop only guards against a
/// pending future spinning forever on a bug, and the replays would then fail by timing out.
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
    wake_output_error: Option<String>,
    stop: bool,
    log: Vec<String>,
}

impl RunHost for FakeHost {
    fn now_ms(&self) -> i64 {
        self.now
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
        self.sends
            .pop_front()
            .unwrap_or_else(|| Err(SendError::Raw("no scripted send".into())))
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

    async fn respond_approved(&mut self, tool_call_id: &str) -> Result<(), StartError> {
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

fn accepted(action: SignalAction, has_output: bool) -> Option<SignalAccepted> {
    Some(SignalAccepted { action, has_output })
}

fn exit_watch(timeout_ms: u64) -> RunWatch {
    RunWatch::new(WatchConfig {
        label: "Factory kickoff run".into(),
        timeout_ms,
        auto_approved_tool: Some("exit".into()),
    })
}

fn record() -> KickoffRecord {
    KickoffRecord {
        id: "sig-1".into(),
        message: "go".into(),
        kickoff_key: "K".into(),
        attempts: 2,
    }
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

fn claimed() -> WatchEvent {
    WatchEvent::Error(Some(RunError {
        message: "already claimed".into(),
        id: Some("AGENT_RESUME_ALREADY_CLAIMED".into()),
        http_status: None,
        provider_auth: false,
    }))
}

#[test]
fn dedupe_and_run_keys_match_dispatcher() {
    assert_eq!(initial_dedupe_key("K"), "factory-kickoff:K");
    assert_eq!(retry_dedupe_key("K", 2, 1), "factory-kickoff:K:retry:2:1");
    assert_eq!(kickoff_run_id("K", 2), "factory-kickoff:K:2");
}

#[test]
fn kickoff_redelivers_under_retry_key_after_deliver_then_wakes() {
    let mut host = FakeHost {
        events: VecDeque::from([(5, end())]),
        sends: VecDeque::from([
            Ok(accepted(SignalAction::Deliver, false)),
            Ok(accepted(SignalAction::Wake, true)),
        ]),
        ..FakeHost::default()
    };
    let mut watch = exit_watch(1_000_000);
    let id = run(run_kickoff(&mut host, &mut watch, &record(), &json!({}))).ok();
    assert_eq!(id.as_deref(), Some("factory-kickoff:K:2"));
    assert_eq!(
        host.log,
        [
            "clear",
            "send:factory-kickoff:K",
            "clear",
            "send:factory-kickoff:K:retry:2:1",
            "consume",
        ]
    );
}

#[test]
fn wake_without_output_is_delivery_failure() {
    let mut host = FakeHost::default();
    let result = run(classify_delivery(
        &mut host,
        Ok(accepted(SignalAction::Wake, false)),
    ));
    assert_eq!(
        result,
        Err(StartError::failed(
            FailureCode::NotificationDeliveryFailed,
            "Factory notification wake had no output.",
        ))
    );
}

#[test]
fn unpersisted_delivery_and_unknown_action_fail_distinctly() {
    let mut host = FakeHost::default();
    assert_eq!(
        run(classify_delivery(&mut host, Ok(None))),
        Err(StartError::failed(
            FailureCode::NotificationDeliveryFailed,
            "Factory notification was persisted without agent delivery.",
        ))
    );
    assert_eq!(
        run(classify_delivery(
            &mut host,
            Ok(accepted(SignalAction::Other("queued".into()), false)),
        )),
        Err(StartError::failed(
            FailureCode::NotificationDeliveryFailed,
            "Factory notification did not reach the agent (queued).",
        ))
    );
}

#[test]
fn send_errors_are_sanitized_or_passed_through() {
    let mut host = FakeHost::default();
    assert_eq!(
        run(classify_delivery(
            &mut host,
            Err(SendError::Raw("boom".into()))
        )),
        Err(StartError::failed(
            FailureCode::NotificationDeliveryFailed,
            "Factory notification delivery failed: boom",
        ))
    );
    let gone = StartError::failed(FailureCode::SessionUnavailable, "gone");
    assert_eq!(
        run(classify_delivery(
            &mut host,
            Err(SendError::Dispatch(gone.clone())),
        )),
        Err(gone)
    );
}

#[test]
fn wake_output_failure_is_sanitized_delivery_failure() {
    let mut host = FakeHost {
        wake_output_error: Some("stream broke".into()),
        ..FakeHost::default()
    };
    assert_eq!(
        run(classify_delivery(
            &mut host,
            Ok(accepted(SignalAction::Wake, true)),
        )),
        Err(StartError::failed(
            FailureCode::NotificationDeliveryFailed,
            "Factory notification delivery failed: stream broke",
        ))
    );
}

#[test]
fn settle_approves_the_exit_tool_then_observes_the_end() {
    let mut host = FakeHost {
        events: VecDeque::from([(1, suspended("c0")), (2, end()), (3, end())]),
        ..FakeHost::default()
    };
    let mut watch = exit_watch(1_000_000);
    assert_eq!(run(run_watch::settle(&mut host, &mut watch)), Ok(()));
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
        run(run_watch::settle(&mut host, &mut watch)),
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
    assert_eq!(run(run_watch::settle(&mut host, &mut watch)), Ok(()));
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
