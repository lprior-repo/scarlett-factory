use std::cell::RefCell;
use std::future::{Future, ready};
use std::task::{Context, Poll, Waker};

use scarlett_runtime::sessions::first_message_capture::{
    FirstMessageCapture, FirstMessageCaptureError, SessionMessage, execute_first_message_capture,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/first_message_capture.json");

fn required_value<'a>(value: &'a Value, key: &str) -> Result<&'a Value, String> {
    value
        .get(key)
        .ok_or_else(|| format!("fixture is missing {key}"))
}

fn required_array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    required_value(value, key)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("fixture field {key} is not an array"))
}

fn required_text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    required_value(value, key)?
        .as_str()
        .ok_or_else(|| format!("fixture field {key} is not a string"))
}

fn required_bool(value: &Value, key: &str) -> Result<bool, String> {
    required_value(value, key)?
        .as_bool()
        .ok_or_else(|| format!("fixture field {key} is not a boolean"))
}

fn deliver(
    event: &Value,
    session_id: Option<&str>,
    storage_failure: Option<&str>,
    capture: &mut FirstMessageCapture,
    active: &mut bool,
    trace: &RefCell<Vec<Value>>,
) -> Result<(), String> {
    let event_type = event.get("type").and_then(Value::as_str);
    let message = event
        .get("message")
        .filter(|value| !value.is_null())
        .map(|value| SessionMessage {
            role: value.get("role").and_then(Value::as_str),
        });
    match capture.observe(event_type, message) {
        Ok(Some(effect)) => {
            let mut warning = None;
            {
                let mut write = std::pin::pin!(execute_first_message_capture(
                    effect,
                    || {
                        *active = false;
                        trace.borrow_mut().push(json!({"effect": "unsubscribe"}));
                    },
                    || {
                        trace.borrow_mut().push(json!({"effect": "readSessionId"}));
                        session_id
                    },
                    |session_id| {
                        let input =
                            session_id.map_or_else(|| json!({}), |id| json!({"sessionId": id}));
                        trace
                            .borrow_mut()
                            .push(json!({"effect": "markFirstMessage", "input": input}));
                        ready(storage_failure.map_or(Ok(()), Err))
                    },
                    |message, error| {
                        warning = Some(json!({"effect": "console.warn", "message": message,
                        "error": {"name": "Error", "message": error}}));
                    },
                ));
                assert_eq!(
                    write.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                    Poll::Ready(())
                );
            }
            trace.borrow_mut().extend(warning);
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(FirstMessageCaptureError::MissingMessage) => {
            trace
                .borrow_mut()
                .push(json!({"effect": "listener_error", "name": "TypeError"}));
            Ok(())
        }
    }
}

#[test]
fn replay_matches_installed_first_message_capture_effects() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    for case in required_array(&fixture, "cases")? {
        let case_name = required_text(case, "name")?;
        let session_id = required_value(case, "sessionId")?.as_str();
        let storage_failure = case.get("storageFailure").and_then(Value::as_str);
        let mut capture = FirstMessageCapture::new();
        let mut active = true;
        let trace = RefCell::new(vec![json!({"effect": "subscribe"})]);
        for event in required_array(case, "events")? {
            if active {
                deliver(
                    event,
                    session_id,
                    storage_failure,
                    &mut capture,
                    &mut active,
                    &trace,
                )?;
            }
        }
        if required_bool(case, "queuedAfterUnsubscribe")? {
            let queued = json!({"type": "message_start", "message": {"role": "assistant"}});
            deliver(
                &queued,
                session_id,
                storage_failure,
                &mut capture,
                &mut active,
                &trace,
            )?;
        }
        if required_bool(case, "unsubscribeAtEnd")? {
            trace.borrow_mut().push(json!({"effect": "unsubscribe"}));
        }
        let observed = trace.into_inner();
        let expected_native_effects = required_array(case, "trace")?;
        if observed != expected_native_effects {
            return Err(format!(
                "{case_name}: native effects {observed:?} differed from {expected_native_effects:?}"
            ));
        }
    }
    Ok(())
}
