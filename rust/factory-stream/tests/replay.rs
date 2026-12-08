//! Replays `stream.jsonl`: every captured session event survives SSE framing
//! and decoding, each scenario's transcript and terminal reason match the
//! original's, live delivery is tenant-scoped and receives no backlog, the
//! reconnect policy matches the client, and a run-changing event touches the
//! project feed.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use common::{TestResult, ensure_eq, load_fixture};
use factory_feed::memory_broker::MemoryBroker;
use factory_feed::topic::Scope;
use factory_stream::event::{ControllerEvent, StreamError, decode};
use factory_stream::feed_touch::touch_for_event;
use factory_stream::hub::{SessionHub, SessionOwners};
use factory_stream::reconnect::{Decision, decide};
use factory_stream::sse::{SseDecoder, encode_frame};
use factory_stream::transcript::{PersistedMessage, RunTranscript, Terminal};
use serde_json::{Value, json};

struct Owners(HashMap<&'static str, &'static str>);

impl SessionOwners for Owners {
    fn tenant_of(&self, session_id: &str) -> Option<String> {
        self.0.get(session_id).map(|tenant| (*tenant).to_owned())
    }
}

/// The captured records of one scenario and session, in capture order.
pub fn session_events(records: &[Value], scenario: &str, session: &str) -> Vec<Value> {
    records
        .iter()
        .filter(|record| record["scenario"] == scenario && record["sessionId"] == session)
        .map(|record| record["event"].clone())
        .collect()
}

fn reduce(records: &[Value], scenario: &str, session: &str) -> Result<RunTranscript, StreamError> {
    let mut transcript = RunTranscript::new();
    for event in session_events(records, scenario, session) {
        transcript.apply(&decode(&event)?);
    }
    Ok(transcript)
}

#[test]
fn every_captured_event_round_trips_through_sse() -> TestResult {
    let records = load_fixture("stream.jsonl")?;
    ensure_eq("record count", &records.len(), &97)?;
    for record in &records {
        let payload = json!({ "event": record["event"] });
        let frame = encode_frame(&payload);
        let mut decoder = SseDecoder::new();
        let decoded = decoder.push(frame.as_bytes());
        ensure_eq("frames", &decoded, &vec![payload.clone()])?;
        decode(&record["event"])?;
    }
    Ok(())
}

#[test]
fn completed_run_persists_its_message_usage_and_terminal() -> TestResult {
    let records = load_fixture("stream.jsonl")?;
    let transcript = reduce(&records, "completed", "s-completed")?;
    ensure_eq(
        "messages",
        &transcript.messages,
        &vec![PersistedMessage {
            id: "<uuid>".to_owned(),
            text: "Hello".to_owned(),
        }],
    )?;
    ensure_eq("steps", &transcript.steps, &1)?;
    ensure_eq(
        "usage",
        &transcript.usage.into_iter().collect::<Vec<_>>(),
        &vec![
            ("completionTokens".to_owned(), 2.0),
            ("promptTokens".to_owned(), 3.0),
            ("totalTokens".to_owned(), 5.0),
        ],
    )?;
    ensure_eq(
        "terminal",
        &transcript.terminal,
        &Some(Terminal {
            reason: "complete".to_owned(),
            error: None,
        }),
    )
}

#[test]
fn failure_and_cancel_paths_keep_what_streamed() -> TestResult {
    let records = load_fixture("stream.jsonl")?;

    let provider = reduce(&records, "provider_error", "s-provider-error")?;
    ensure_eq("provider messages", &provider.messages, &Vec::new())?;
    ensure_eq(
        "provider terminal",
        &provider.terminal,
        &Some(Terminal {
            reason: "error".to_owned(),
            error: Some("provider exploded".to_owned()),
        }),
    )?;

    let midstream = reduce(&records, "midstream_error", "s-midstream-error")?;
    ensure_eq(
        "midstream messages",
        &midstream.messages,
        &vec![PersistedMessage {
            id: "<uuid>".to_owned(),
            text: "Hel".to_owned(),
        }],
    )?;
    ensure_eq(
        "midstream terminal",
        &midstream.terminal,
        &Some(Terminal {
            reason: "error".to_owned(),
            error: Some("mid-stream boom".to_owned()),
        }),
    )?;

    let cancel = reduce(&records, "cancel", "s-cancel")?;
    ensure_eq(
        "cancel messages",
        &cancel.messages,
        &vec![PersistedMessage {
            id: "<uuid>".to_owned(),
            text: "Par".to_owned(),
        }],
    )?;
    ensure_eq(
        "cancel terminal",
        &cancel.terminal,
        &Some(Terminal {
            reason: "aborted".to_owned(),
            error: None,
        }),
    )
}

#[test]
fn concurrent_sessions_reduce_independently() -> TestResult {
    let records = load_fixture("stream.jsonl")?;
    let a = reduce(&records, "two_sessions", "s-two-a")?;
    let b = reduce(&records, "two_sessions", "s-two-b")?;
    ensure_eq("a text", &a.messages[0].text, &"AAA".to_owned())?;
    ensure_eq("b text", &b.messages[0].text, &"BBB".to_owned())?;
    ensure_eq("a total", &a.usage.get("totalTokens").copied(), &Some(7.0))?;
    ensure_eq(
        "b prompt",
        &b.usage.get("promptTokens").copied(),
        &Some(6.0),
    )
}

#[test]
fn disconnect_capture_has_no_backlog_on_resubscribe() -> TestResult {
    let records = load_fixture("stream.jsonl")?;
    let late = session_events(&records, "disconnect", "s-disconnect")
        .into_iter()
        .find(|event| event["type"] == "late_events")
        .ok_or("disconnect capture has no late_events record")?;
    ensure_eq("late count", &late["count"], &json!(0))
}

#[test]
fn live_delivery_is_scoped_to_tenant_and_session() -> TestResult {
    let owners = Owners(HashMap::from([("s-a", "org-a"), ("s-b", "org-b")]));
    let hub = SessionHub::new();
    let event = ControllerEvent::MessageEnd {
        id: "m1".to_owned(),
    };
    ensure_eq(
        "foreign tenant",
        &hub.subscribe(&owners, "org-b", "s-a", |_| Ok(())).err(),
        &Some(StreamError::NotFound),
    )?;
    ensure_eq(
        "unknown session",
        &hub.subscribe(&owners, "org-a", "s-missing", |_| Ok(()))
            .err(),
        &Some(StreamError::NotFound),
    )?;
    let (seen, sink) = collector();
    let (seen_other, sink_other) = collector();
    hub.subscribe(&owners, "org-a", "s-a", sink)?;
    hub.subscribe(&owners, "org-b", "s-b", sink_other)?;
    ensure_eq(
        "delivered to s-a",
        &hub.publish("s-a", &event).delivered,
        &1,
    )?;
    ensure_eq("no one on s-c", &hub.publish("s-c", &event).delivered, &0)?;
    ensure_eq("received", &take(&seen)?, &vec![event])?;
    ensure_eq("other session untouched", &take(&seen_other)?.len(), &0)
}

#[test]
fn late_subscriber_gets_no_earlier_events() -> TestResult {
    let owners = Owners(HashMap::from([("s-a", "org-a")]));
    let hub = SessionHub::new();
    hub.publish("s-a", &ControllerEvent::AgentStart);
    let (seen, sink) = collector();
    hub.subscribe(&owners, "org-a", "s-a", sink)?;
    ensure_eq("backlog", &take(&seen)?.len(), &0)
}

#[test]
fn unsubscribed_session_stream_receives_nothing_more() -> TestResult {
    let owners = Owners(HashMap::from([("s-a", "org-a")]));
    let hub = SessionHub::new();
    let (seen, sink) = collector();
    let id = hub.subscribe(&owners, "org-a", "s-a", sink)?;
    hub.publish("s-a", &ControllerEvent::AgentStart);
    ensure_eq("removed", &hub.unsubscribe("s-a", id), &true)?;
    hub.publish("s-a", &ControllerEvent::AgentStart);
    ensure_eq("only the first event", &take(&seen)?.len(), &1)
}

type Seen = Arc<Mutex<Vec<ControllerEvent>>>;

fn collector() -> (
    Seen,
    impl Fn(&ControllerEvent) -> Result<(), String> + Send + Sync + 'static,
) {
    let seen = Seen::default();
    let sink = Arc::clone(&seen);
    (seen, move |event: &ControllerEvent| {
        sink.lock()
            .map_err(|error| error.to_string())?
            .push(event.clone());
        Ok(())
    })
}

fn take(seen: &Seen) -> Result<Vec<ControllerEvent>, String> {
    let mut events = seen.lock().map_err(|error| error.to_string())?;
    Ok(std::mem::take(&mut *events))
}

#[test]
fn reconnect_stops_on_terminal_status_only() -> TestResult {
    ensure_eq("404", &decide(404), &Decision::Stop)?;
    ensure_eq("500 retries", &decide(500), &Decision::Retry)
}

#[test]
fn run_changing_event_touches_the_feed() -> TestResult {
    let broker = MemoryBroker::new();
    let scope = Scope {
        org_id: "org-a".to_owned(),
        factory_project_id: "p1".to_owned(),
    };
    ensure_eq(
        "agent_start touches",
        &touch_for_event(&broker, &scope, &ControllerEvent::AgentStart)
            .map_err(|error| error.to_string()),
        &Ok(true),
    )?;
    ensure_eq(
        "message_end does not",
        &touch_for_event(
            &broker,
            &scope,
            &ControllerEvent::MessageEnd { id: "m".to_owned() },
        )
        .map_err(|error| error.to_string()),
        &Ok(false),
    )
}
