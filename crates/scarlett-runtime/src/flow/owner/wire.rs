use std::io::{self, Write};

use scarlett_flow::engine::{Admission, Status};
use scarlett_flow::ids::{FiringId, ScopeId};
use scarlett_flow::limits::MAX_EXECUTIONS;
use scarlett_flow::{Event, Record, State};
use serde::{Deserialize, Serialize};
use sqlx::Error;
use uuid::Uuid;

use super::{Active, Ready};
use crate::flow::steps;
use crate::flow::store::types::{MAX_PAYLOAD, Message, Record as Stored, StepKey};

fn invalid() -> Error {
    Error::Protocol("invalid flow wire data".into())
}

struct Compare<'a>(&'a [u8]);

impl Write for Compare<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .strip_prefix(bytes)
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn same_bytes<T: Serialize + ?Sized>(
    expected: &T,
    actual: &T,
    scratch: &mut Vec<u8>,
) -> Result<bool, Error> {
    scratch.clear();
    serde_json::to_writer(&mut *scratch, expected).map_err(|_| invalid())?;
    let mut comparison = Compare(scratch);
    match serde_json::to_writer(&mut comparison, actual) {
        Ok(()) => Ok(comparison.0.is_empty()),
        Err(error) if error.io_error_kind() == Some(io::ErrorKind::InvalidData) => Ok(false),
        Err(_) => Err(invalid()),
    }
}

fn canonical<'a, T: Deserialize<'a> + Serialize>(body: &'a str) -> Result<T, Error> {
    if body.len() > MAX_PAYLOAD {
        return Err(invalid());
    }
    let value: T = serde_json::from_str(body).map_err(|_| invalid())?;
    let mut comparison = Compare(body.as_bytes());
    serde_json::to_writer(&mut comparison, &value).map_err(|_| invalid())?;
    if !comparison.0.is_empty() {
        return Err(invalid());
    }
    Ok(value)
}

pub(super) fn encode(record: &Record) -> Result<Stored, Error> {
    let (origin, body) = match record {
        Record::Host(event) => ("host", serde_json::to_string(event)),
        _ => ("engine", serde_json::to_string(record)),
    };
    let body = body.map_err(|_| invalid())?;
    if body.len() > MAX_PAYLOAD {
        return Err(invalid());
    }
    Ok(Stored {
        origin: origin.to_owned(),
        body,
    })
}

pub(super) fn decode(record: &Stored) -> Result<Record, Error> {
    match record.origin.as_str() {
        "host" => canonical(&record.body).map(Record::Host),
        "engine" => match canonical(&record.body)? {
            Record::Host(_) => Err(invalid()),
            record => Ok(record),
        },
        _ => Err(invalid()),
    }
}

fn number(text: &str) -> Result<u32, Error> {
    if text.starts_with('+') || (text.starts_with('0') && text.len() > 1) {
        return Err(invalid());
    }
    text.parse().map_err(|_| invalid())
}

fn component(key: &str) -> Result<(u32, &str), Error> {
    let (first, rest) = key.split_once(':').ok_or_else(invalid)?;
    Ok((number(first)?, rest))
}

fn started(active: &Active, execution: u32, body: &str) -> Result<Event, Error> {
    let event = canonical(body)?;
    let Event::Started {
        execution: actual,
        entry,
        max_executions,
        ..
    } = &event
    else {
        return Err(invalid());
    };
    if active.lease.next_seq != 0
        || *actual != execution
        || *max_executions as usize != MAX_EXECUTIONS
        || entry.is_some() != (execution != 0)
        || entry.is_some_and(|node| !active.state.live().active(node))
    {
        return Err(invalid());
    }
    Ok(event)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Workspace<'a> {
    state: &'a str,
    scope: u32,
    execution: u32,
    instance: i32,
    machine: String,
    sandbox_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    class: Option<&'a str>,
}

fn workspace(active: &mut Active, key: &str, execution: u32, body: &str) -> Result<Event, Error> {
    let (scope, suffix) = component(key)?;
    let lost = suffix.strip_suffix(":lost");
    let instance = number(lost.map_or(suffix, |value| value))?;
    let notice: Workspace<'_> = canonical(body)?;
    let id = ScopeId::new(scope);
    if notice.scope != scope
        || notice.execution != execution
        || notice.instance <= 0
        || notice.instance as u32 != instance
        || notice.machine.is_empty()
        || notice.machine.len() > 256
        || notice.machine.contains('\0')
        || notice
            .sandbox_ref
            .as_ref()
            .is_some_and(|path| path.is_empty() || path.len() > 4096 || path.contains('\0'))
        || active
            .state
            .live()
            .graph()
            .scopes
            .get(id.as_usize())
            .is_none()
    {
        return Err(invalid());
    }
    match (
        notice.state,
        lost.is_some(),
        notice.class,
        notice.sandbox_ref,
    ) {
        ("acquired", false, None, Some(path)) => {
            active.spaces.insert(scope, (notice.machine, path));
            Ok(Event::Acquired(id))
        }
        ("failed", false, None, None) | ("failed", true, Some("workspace_lost"), _) => {
            active.spaces.remove(&scope);
            Ok(Event::ScopeFailed(id))
        }
        _ => Err(invalid()),
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Loss<'a> {
    class: &'a str,
    execution: u32,
    firing: FiringId,
    attempt: u32,
}

fn finished(firing: FiringId, attempt: u32, status: Status, class: &str) -> Event {
    let mut outcome = steps::failure(class);
    outcome.status = status;
    Event::Finished {
        firing,
        attempt,
        outcome,
    }
}

fn receipt(
    state: &State,
    key: &str,
    execution: u32,
    queued_control: bool,
    body: &str,
) -> Result<Option<Event>, Error> {
    let (id, suffix) = component(key)?;
    let firing = FiringId::new(id);
    let attempt = number(suffix)?;
    let (node, current) = state.attempt(firing).ok_or_else(invalid)?;
    if attempt == 0 || attempt > current {
        return Err(invalid());
    }
    let event = if queued_control || body.starts_with("{\"class\":") {
        let loss: Loss<'_> = canonical(body)?;
        if loss.execution != execution || loss.firing != firing || loss.attempt != attempt {
            return Err(invalid());
        }
        let status = match loss.class {
            "cancelled" | "killed" => Status::Cancelled,
            "uncertain" | "worker_lost" | "workspace_lost" if !queued_control => Status::Failure,
            _ => return Err(invalid()),
        };
        finished(firing, attempt, status, loss.class)
    } else {
        let Event::Finished {
            firing: actual,
            attempt: observed,
            outcome,
        } = canonical(body)?
        else {
            return Err(invalid());
        };
        if actual != firing || observed != attempt {
            return Err(invalid());
        }
        let kind = &state
            .live()
            .graph()
            .nodes
            .get(node.as_usize())
            .ok_or_else(invalid)?
            .kind;
        if matches!(kind.as_str(), "ask" | "workflow") && outcome.splice.is_some() {
            return Err(invalid());
        }
        Event::Finished {
            firing,
            attempt,
            outcome: steps::results::accept(outcome),
        }
    };
    Ok((attempt == current).then_some(event))
}

fn control(state: &State, request: &str, body: &str) -> Result<Option<Event>, Error> {
    if request.is_empty() || request.len() > 256 || request.chars().any(char::is_control) {
        return Err(invalid());
    }
    let event = canonical(body)?;
    let pending = match &event {
        Event::Cancel(_) | Event::Kill(_) | Event::Deliver { .. } => true,
        Event::Admitted {
            firing, decision, ..
        } => {
            match decision {
                Admission::Admit => {
                    if let Some(id) = firing {
                        let (node, _) = state.attempt(*id).ok_or_else(invalid)?;
                        let kind = &state
                            .live()
                            .graph()
                            .nodes
                            .get(node.as_usize())
                            .ok_or_else(invalid)?
                            .kind;
                        if !matches!(
                            kind.as_str(),
                            "noop" | "ask" | "process" | "judge" | "workflow"
                        ) {
                            return Err(invalid());
                        }
                    }
                }
                Admission::Block(reason) if !reason.trim().is_empty() => {}
                _ => return Err(invalid()),
            }
            state.awaits_decision(&event)
        }
        Event::Routed { .. } => state.awaits_decision(&event),
        _ => return Err(invalid()),
    };
    Ok(pending.then_some(event))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Child<'a> {
    event: &'a str,
    run_id: &'a str,
    status: &'a str,
}

fn child(key: &str, body: &str) -> Result<(), Error> {
    let notice: Child<'_> = canonical(body)?;
    if notice.event != "child.finished"
        || notice.run_id != key
        || Uuid::try_parse(key).is_err()
        || !matches!(notice.status, "success" | "failed" | "cancelled" | "halted")
    {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn inbox(
    active: &mut Active,
    key: &str,
    msg: &Message,
    ready: &mut Ready,
) -> Result<(), Error> {
    let execution = u32::try_from(active.lease.execution).map_err(|_| invalid())?;
    if execution as usize >= MAX_EXECUTIONS || msg.id <= 0 || msg.body.len() > MAX_PAYLOAD {
        return Err(invalid());
    }
    let body = msg.body.as_str();
    let event = if key == "start" && execution == 0 {
        Some(started(active, execution, body)?)
    } else if let Some(value) = key.strip_prefix("restart:") {
        if execution == 0 || number(value)? != execution {
            return Err(invalid());
        }
        Some(started(active, execution, body)?)
    } else if let Some(value) = key.strip_prefix("child:") {
        child(value, body)?;
        None
    } else if let Some(value) = key.strip_prefix("external:recheck:") {
        let (version, request) = component(value)?;
        let (firing, attempt): (FiringId, u32) = canonical(body)?;
        if request.is_empty()
            || request.len() > 256
            || request.chars().any(char::is_control)
            || firing.get() == 0
            || attempt == 0
            || version > execution
        {
            return Err(invalid());
        }
        if version == execution {
            ready.recheck.insert((firing, attempt));
        }
        None
    } else {
        let (kind, value) = key.split_once(':').ok_or_else(invalid)?;
        let value = if kind == "external" {
            value.strip_prefix("control:").ok_or_else(invalid)?
        } else {
            value
        };
        let (actual, tail) = component(value)?;
        if execution != actual {
            return Err(invalid());
        }
        match kind {
            "scope" => Some(workspace(active, tail, execution, body)?),
            "step" | "control" => receipt(&active.state, tail, execution, kind == "control", body)?,
            "external" => control(&active.state, tail, body)?,
            _ => return Err(invalid()),
        }
    };
    if let Some(event) = event {
        ready.events.push(event);
    }
    ready.applied.push(msg.id);
    Ok(())
}

pub(super) fn timer(key: StepKey, kind: String, ready: &mut Ready) -> Result<(), Error> {
    let firing = FiringId::new(u32::try_from(key.firing).map_err(|_| invalid())?);
    let attempt = u32::try_from(key.attempt).map_err(|_| invalid())?;
    if key.execution < 0
        || key.execution as usize >= MAX_EXECUTIONS
        || firing.get() == 0
        || attempt == 0
    {
        return Err(invalid());
    }
    let event = match kind.as_str() {
        "retry" => Event::Elapsed { firing, attempt },
        "timeout" | "cancel_grace" => {
            if ready.fired.iter().any(|(id, n, previous)| {
                *id == key.firing && *n == key.attempt && previous != "retry"
            }) {
                return Ok(());
            }
            if kind == "timeout" {
                finished(firing, attempt, Status::TimedOut, "timeout")
            } else {
                finished(firing, attempt, Status::Cancelled, "killed")
            }
        }
        _ => return Err(invalid()),
    };
    ready.events.push(event);
    ready.fired.push((key.firing, key.attempt, kind));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use scarlett_flow::engine::ErrorKind;
    use serde_json::Value;

    #[test]
    fn host_event_and_engine_record_have_distinct_canonical_shapes() -> Result<(), Error> {
        let host = Record::Host(Event::StepStarted {
            firing: FiringId::new(9),
            attempt: 3,
        });
        let engine = Record::Error(ErrorKind::UnknownFiring);
        let encoded = encode(&host)?;
        assert_eq!(encoded.origin, "host");
        assert_eq!(encoded.body, r#"{"StepStarted":{"firing":9,"attempt":3}}"#);
        assert_eq!(decode(&encoded)?, host);
        let encoded = encode(&engine)?;
        assert_eq!(encoded.origin, "engine");
        assert_eq!(encoded.body, r#"{"Error":"unknown_firing"}"#);
        assert_eq!(decode(&encoded)?, engine);
        Ok(())
    }

    #[test]
    fn rejects_wrong_origin_ignored_fields_and_alternate_bytes() {
        for (origin, body) in [
            ("invalid", r#"{"Error":"limit"}"#),
            ("host", r#"{"Error":"limit"}"#),
            ("engine", r#"{"Host":"RejectedPayload"}"#),
            ("host", r#"{"Host":"RejectedPayload"}"#),
            (
                "host",
                r#"{"StepStarted":{"firing":1,"attempt":1,"extra":true}}"#,
            ),
            (
                "engine",
                r#"{"Applied":{"firing":1,"group":2,"edge":null,"extra":true}}"#,
            ),
            ("host", r#"{"StepStarted":{"attempt":1,"firing":1}}"#),
            ("host", r#""RejectedPayload" "#),
            ("engine", r#"{ "Error":"limit"}"#),
        ] {
            let stored = Stored {
                origin: origin.to_owned(),
                body: body.to_owned(),
            };
            assert!(matches!(decode(&stored), Err(Error::Protocol(_))));
        }
    }

    #[test]
    fn payload_limit_excludes_the_host_wrapper_only() -> Result<(), Error> {
        let event = |length| {
            Record::Host(Event::Deliver {
                firing: FiringId::new(1),
                value: Value::String("x".repeat(length)),
            })
        };
        let room = MAX_PAYLOAD - encode(&event(0))?.body.len();
        let at_limit = event(room);
        let encoded = encode(&at_limit)?;
        assert_eq!(encoded.body.len(), MAX_PAYLOAD);
        assert_eq!(decode(&encoded)?, at_limit);
        let over = event(room + 1);
        assert!(encode(&over).is_err());
        let Record::Host(over) = over else {
            return Err(invalid());
        };
        let body = serde_json::to_string(&over).map_err(|_| invalid())?;
        assert!(
            decode(&Stored {
                origin: "host".into(),
                body
            })
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn competing_deadlines_finish_the_attempt_only_once() -> Result<(), Error> {
        let key = StepKey {
            run_id: Uuid::nil(),
            execution: 0,
            firing: 1,
            attempt: 2,
        };
        let mut ready = Ready::default();
        timer(key, "timeout".into(), &mut ready)?;
        timer(key, "cancel_grace".into(), &mut ready)?;
        assert_eq!(ready.fired, [(1, 2, "timeout".to_owned())]);
        assert!(
            matches!(ready.events.as_slice(), [Event::Finished { attempt: 2, outcome, .. }] if outcome.status == Status::TimedOut)
        );
        Ok(())
    }
}
