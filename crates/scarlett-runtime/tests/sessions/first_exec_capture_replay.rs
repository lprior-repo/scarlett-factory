use std::error::Error;
use std::future::{Future, ready};
use std::io::{Error as IoError, ErrorKind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use scarlett_runtime::sessions::first_exec_capture::{
    FirstExecEffect, FirstExecEffectError, FirstExecObserver, SessionEvent,
    execute_first_exec_capture, is_meaningful_tool_name, observe_session_first_exec,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/first_exec_capture.json");

type TestResult<T> = Result<T, Box<dyn Error>>;

#[derive(Clone, Copy)]
enum AuditOutcome {
    Resolve,
    Reject,
    Throw,
}

struct EffectState {
    session_id: String,
    audit_outcome: AuditOutcome,
    audit_error: String,
    identity_error: Option<String>,
    unsubscribe_error: Option<String>,
    trace: Vec<Value>,
    warnings: Vec<Value>,
}

struct SyntheticBus {
    listener: Option<FirstExecObserver>,
    state: Arc<Mutex<EffectState>>,
    warning_sink_failed: Arc<AtomicBool>,
}

impl SyntheticBus {
    fn new(case: &Value) -> TestResult<Self> {
        let audit_outcome = match field_str(case, "auditOutcome")? {
            "resolve" => AuditOutcome::Resolve,
            "reject" => AuditOutcome::Reject,
            "throw" => AuditOutcome::Throw,
            other => return Err(invalid(format!("unknown audit outcome {other}"))),
        };
        let audit_error = match case.get("auditError").and_then(Value::as_str) {
            Some(message) => message.to_owned(),
            None => String::new(),
        };
        let identity_error = case
            .get("identityError")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let unsubscribe_error = case
            .get("unsubscribeError")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(Self {
            listener: None,
            state: Arc::new(Mutex::new(EffectState {
                session_id: field_str(case, "sessionId")?.to_owned(),
                audit_outcome,
                audit_error,
                identity_error,
                unsubscribe_error,
                trace: Vec::new(),
                warnings: Vec::new(),
            })),
            warning_sink_failed: Arc::new(AtomicBool::new(false)),
        })
    }

    fn subscribe(
        &mut self,
        observer: FirstExecObserver,
        subscribe_error: Option<&str>,
    ) -> TestResult<bool> {
        let mut state = state_lock(&self.state).map_err(invalid)?;
        state.trace.push(json!({"op": "subscribe"}));
        if let Some(message) = subscribe_error {
            state
                .trace
                .push(json!({"op": "registration_error", "message": message}));
            return Ok(false);
        }
        drop(state);
        self.listener = Some(observer);
        Ok(true)
    }

    fn emit(&mut self, event: SessionEvent<'_>, event_type: &str) -> TestResult<()> {
        state_lock(&self.state)
            .map_err(invalid)?
            .trace
            .push(json!({"op": "emit", "type": event_type}));
        let effect = match self.listener.as_mut() {
            Some(listener) => listener.on_event(event),
            None => None,
        };
        if let Some(effect) = effect {
            self.execute(effect)?;
        }
        Ok(())
    }

    fn execute(&mut self, effect: FirstExecEffect) -> TestResult<()> {
        let unsubscribe_state = Arc::clone(&self.state);
        let listener = &mut self.listener;
        let unsubscribe = move || -> Result<(), String> {
            let mut state = state_lock(&unsubscribe_state)?;
            state.trace.push(json!({"op": "unsubscribe"}));
            if let Some(message) = state.unsubscribe_error.take() {
                return Err(message);
            }
            *listener = None;
            Ok(())
        };

        let identity_state = Arc::clone(&self.state);
        let read_session_id = move || -> Result<String, String> {
            let mut state = state_lock(&identity_state)?;
            state.trace.push(json!({"op": "get_id"}));
            match state.identity_error.take() {
                Some(message) => Err(message),
                None => Ok(state.session_id.clone()),
            }
        };

        let write_state = Arc::clone(&self.state);
        let mark_first_meaningful_exec = move |session_id: String| {
            let mut state = state_lock(&write_state)?;
            state
                .trace
                .push(json!({"op": "audit_write", "sessionId": session_id}));
            match state.audit_outcome {
                AuditOutcome::Resolve => Ok(ready(Ok(()))),
                AuditOutcome::Reject => Ok(ready(Err(state.audit_error.clone()))),
                AuditOutcome::Throw => Err(state.audit_error.clone()),
            }
        };

        let warning_state = Arc::clone(&self.state);
        let warning_sink_failed = Arc::clone(&self.warning_sink_failed);
        let warn = move |message: &'static str, error: String| match state_lock(&warning_state) {
            Ok(mut state) => {
                state.trace.push(json!({
                    "op": "warn",
                    "message": message,
                    "error": error.clone()
                }));
                state
                    .warnings
                    .push(json!({"message": message, "error": error}));
            }
            Err(_) => warning_sink_failed.store(true, Ordering::Relaxed),
        };

        let future = match execute_first_exec_capture(
            effect,
            unsubscribe,
            read_session_id,
            mark_first_meaningful_exec,
            warn,
        ) {
            Ok(future) => future,
            Err(
                FirstExecEffectError::Unsubscribe(message)
                | FirstExecEffectError::SessionIdentity(message)
                | FirstExecEffectError::StartWrite(message),
            ) => {
                state_lock(&self.state)
                    .map_err(invalid)?
                    .trace
                    .push(json!({"op": "callback_error", "message": message}));
                return Ok(());
            }
        };
        poll_ready(future)
    }

    fn unsubscribe_now(&mut self) -> Result<(), String> {
        let mut state = state_lock(&self.state)?;
        state.trace.push(json!({"op": "unsubscribe"}));
        if let Some(message) = state.unsubscribe_error.take() {
            return Err(message);
        }
        self.listener = None;
        Ok(())
    }

    fn teardown(&mut self, has_unsubscribe: bool) -> TestResult<()> {
        if !has_unsubscribe {
            return Ok(());
        }
        if let Err(message) = self.unsubscribe_now() {
            state_lock(&self.state)
                .map_err(invalid)?
                .trace
                .push(json!({"op": "teardown_error", "message": message}));
        }
        Ok(())
    }

    fn trace(&self) -> TestResult<Vec<Value>> {
        Ok(state_lock(&self.state).map_err(invalid)?.trace.clone())
    }

    fn warnings(&self) -> TestResult<Vec<Value>> {
        Ok(state_lock(&self.state).map_err(invalid)?.warnings.clone())
    }
}

fn state_lock<'a>(
    state: &'a Arc<Mutex<EffectState>>,
) -> Result<MutexGuard<'a, EffectState>, String> {
    state
        .lock()
        .map_err(|_| "synthetic event state was poisoned".to_owned())
}

fn poll_ready<F: Future<Output = ()>>(future: F) -> TestResult<()> {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(()) => Ok(()),
        Poll::Pending => Err(invalid(
            "store future was not ready during deterministic replay",
        )),
    }
}

fn invalid(message: impl Into<String>) -> Box<dyn Error> {
    Box::new(IoError::new(ErrorKind::InvalidData, message.into()))
}

fn field_str<'a>(value: &'a Value, key: &str) -> TestResult<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(format!("missing string field {key}")))
}

fn field_bool(value: &Value, key: &str) -> TestResult<bool> {
    value
        .get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| invalid(format!("missing boolean field {key}")))
}

fn field_array<'a>(value: &'a Value, key: &str) -> TestResult<&'a [Value]> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| invalid(format!("missing array field {key}")))
}

fn session_event(value: &Value) -> TestResult<SessionEvent<'_>> {
    let event_type = field_str(value, "type")?;
    match event_type {
        "tool_start" => Ok(SessionEvent::ToolStart {
            tool_call_id: field_str(value, "toolCallId")?,
            tool_name: value.get("toolName").and_then(Value::as_str),
        }),
        "tool_suspended" => Ok(SessionEvent::ToolSuspended {
            tool_call_id: field_str(value, "toolCallId")?,
        }),
        "tool_suspension_cancelled" => Ok(SessionEvent::ToolSuspensionCancelled {
            tool_call_id: field_str(value, "toolCallId")?,
        }),
        "agent_end" => Ok(SessionEvent::AgentEnd),
        "tool_end" => Ok(SessionEvent::ToolEnd {
            tool_call_id: field_str(value, "toolCallId")?,
            is_error: field_bool(value, "isError")?,
            denied: field_bool(value, "denied")?,
        }),
        other => Err(invalid(format!("unknown event type {other}"))),
    }
}

fn require_equal<T>(actual: &T, expected: &T, context: &str) -> TestResult<()>
where
    T: std::fmt::Debug + PartialEq,
{
    if actual == expected {
        return Ok(());
    }
    Err(invalid(format!(
        "{context}: expected {expected:?}, got {actual:?}"
    )))
}

#[test]
fn replays_installed_capture_registration_events_effects_errors_and_teardown() -> TestResult<()> {
    let capture: Value = serde_json::from_str(FIXTURE)?;
    for classification in field_array(&capture, "classification")? {
        let name = match classification.get("name") {
            Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value.as_str()),
            _ => return Err(invalid("invalid classification name")),
        };
        let expected = field_bool(classification, "meaningful")?;
        require_equal(
            &is_meaningful_tool_name(name),
            &expected,
            "meaningful tool classification",
        )?;
    }

    for case in field_array(&capture, "cases")? {
        let mut bus = SyntheticBus::new(case)?;
        let has_unsubscribe = bus.subscribe(
            observe_session_first_exec(),
            case.get("subscribeError").and_then(Value::as_str),
        )?;
        for event in field_array(case, "events")? {
            bus.emit(session_event(event)?, field_str(event, "type")?)?;
        }
        bus.teardown(has_unsubscribe)?;

        let name = field_str(case, "name")?;
        require_equal(
            &has_unsubscribe,
            &field_bool(case, "hasUnsubscribe")?,
            &format!("{name}: unsubscribe return"),
        )?;
        require_equal(
            &bus.trace()?,
            &field_array(case, "trace")?.to_vec(),
            &format!("{name}: event/effect trace"),
        )?;
        require_equal(
            &bus.warnings()?,
            &field_array(case, "warnings")?.to_vec(),
            &format!("{name}: warnings"),
        )?;
        let active_listener_count = match bus.listener.is_some() {
            true => 1_u64,
            false => 0_u64,
        };
        let expected_listener_count = case
            .get("activeListeners")
            .and_then(Value::as_u64)
            .ok_or_else(|| invalid(format!("{name}: missing active listener count")))?;
        require_equal(
            &active_listener_count,
            &expected_listener_count,
            &format!("{name}: listener teardown"),
        )?;
        if bus.warning_sink_failed.load(Ordering::Relaxed) {
            return Err(invalid(format!("{name}: warning sink failed")));
        }
    }
    Ok(())
}
