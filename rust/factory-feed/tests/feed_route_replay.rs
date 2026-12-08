//! Replays `feed_route.jsonl`: the access gate's statuses and bodies, the SSE
//! frames a subscriber receives in publish order, scoping, keepalive pings,
//! unsubscribe on disconnect, and no backlog on reconnect.

mod common;

use std::error::Error;

use common::{TestResult, ensure_eq, load, raw_event, scope_of, str_field};
use factory_feed::broker::Broker;
use factory_feed::event::Event;
use factory_feed::feed::{
    FEED_KEEPALIVE_MS, FeedStream, PING_FRAME, ProjectLookup, TenantContext, announce_move, gate,
    touch_feed,
};
use factory_feed::memory_broker::MemoryBroker;
use serde_json::{Value, json};

const ORG: &str = "org-a";
const PROJECT: &str = "0f8b1c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";
const PROJECT_B: &str = "11111111-2222-4333-8444-555555555555";

/// The capture's project store: two rows, both in `org-a`.
struct Store;

impl ProjectLookup for Store {
    fn project_exists(&self, org_id: &str, project_id: &str) -> bool {
        org_id == ORG && (project_id == PROJECT || project_id == PROJECT_B)
    }
}

/// The capture's tenant header: `none` has no tenant, `noorg` a tenant
/// without an organization, `emptyorg` an empty organization id.
fn tenant_for(header: &str) -> Option<TenantContext> {
    match header {
        "none" => None,
        "noorg" => Some(TenantContext { org_id: None }),
        "emptyorg" => Some(TenantContext {
            org_id: Some(String::new()),
        }),
        org => Some(TenantContext {
            org_id: Some(org.to_owned()),
        }),
    }
}

fn project_from_path(path: &str) -> Result<&str, Box<dyn Error>> {
    match path
        .strip_prefix("/web/factory/projects/")
        .and_then(|rest| rest.strip_suffix("/feed-events"))
    {
        Some(project) => Ok(project),
        None => Err(format!("unexpected path {path}").into()),
    }
}

struct Conn {
    status: u16,
    text: String,
    stream: Option<FeedStream>,
}

/// Runs one recorded case and returns what the capture recorded, in the
/// same shape: per-connection status and text, listener counts, and the
/// keepalive interval delays of streams that opened.
fn run_case(record: &Value, broker: &MemoryBroker) -> Result<Value, Box<dyn Error>> {
    let mut run = CaseRun::default();
    let steps = record
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("case has no steps")?;
    for step in steps {
        run.apply(step, broker)?;
        run.drain_streams();
    }
    Ok(run.into_json())
}

#[derive(Default)]
struct CaseRun {
    conns: std::collections::BTreeMap<String, Conn>,
    listeners: Vec<Value>,
    interval_delays: Vec<u64>,
}

impl CaseRun {
    fn apply(&mut self, step: &Value, broker: &MemoryBroker) -> TestResult {
        match str_field(step, "op")? {
            "open" => self.open(step, broker),
            "publish" => publish_step(step, broker),
            "tick" => {
                for conn in self.conns.values_mut().filter(|conn| conn.stream.is_some()) {
                    conn.text.push_str(PING_FRAME);
                }
                Ok(())
            }
            "disconnect" => {
                if let Some(conn) = self.conns.get_mut(str_field(step, "conn")?) {
                    conn.stream = None;
                }
                Ok(())
            }
            "listeners" => {
                let topic = str_field(step, "topic")?;
                self.listeners
                    .push(json!({ "topic": topic, "count": broker.subscriber_count(topic) }));
                Ok(())
            }
            other => Err(format!("unknown op {other}").into()),
        }
    }

    fn open(&mut self, step: &Value, broker: &MemoryBroker) -> TestResult {
        let key = str_field(step, "conn")?.to_owned();
        let project = project_from_path(str_field(step, "path")?)?;
        let header = step["headers"]["x-tenant"].as_str().unwrap_or("none");
        let tenant = tenant_for(header);
        let conn = match gate(tenant.as_ref(), project, &Store) {
            Err(error) => Conn {
                status: error.status(),
                text: error.body(),
                stream: None,
            },
            Ok(scope) => {
                let stream = FeedStream::open(broker, &scope)?;
                self.interval_delays.push(FEED_KEEPALIVE_MS);
                Conn {
                    status: 200,
                    text: PING_FRAME.to_owned(),
                    stream: Some(stream),
                }
            }
        };
        self.conns.insert(key, conn);
        Ok(())
    }

    fn drain_streams(&mut self) {
        for conn in self.conns.values_mut() {
            if let Some(stream) = &conn.stream {
                conn.text.push_str(&stream.drain());
            }
        }
    }

    fn into_json(self) -> Value {
        let streams: serde_json::Map<String, Value> = self
            .conns
            .into_iter()
            .map(|(key, conn)| (key, json!({ "status": conn.status, "text": conn.text })))
            .collect();
        json!({
            "streams": streams,
            "listenerCounts": self.listeners,
            "intervalDelays": self.interval_delays,
        })
    }
}

fn publish_step(step: &Value, broker: &MemoryBroker) -> TestResult {
    match step.get("via").and_then(Value::as_str) {
        Some("touchFeed") => touch_feed(broker, &scope_of(&step["scope"])?)?,
        Some("announceMove") => {
            announce_move(broker, &scope_of(&step["scope"])?, step["move"].clone())?
        }
        Some(other) => return Err(format!("unknown publish via {other}").into()),
        None => {
            let event: Event = raw_event(&step["event"])?;
            broker.publish(str_field(step, "topic")?, event)?;
        }
    }
    Ok(())
}

/// The recorded outcome of a case, projected to the fields the replay produces.
fn expected_outcome(record: &Value) -> Result<Value, Box<dyn Error>> {
    let mut streams = serde_json::Map::new();
    if let Some(recorded) = record.get("streams").and_then(Value::as_object) {
        for (key, stream) in recorded {
            streams.insert(
                key.clone(),
                json!({ "status": stream["status"], "text": stream["text"] }),
            );
        }
    }
    let interval_delays: Vec<Value> = record
        .get("intervals")
        .and_then(Value::as_array)
        .map(|intervals| {
            intervals
                .iter()
                .map(|interval| interval["delay"].clone())
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "streams": streams,
        "listenerCounts": record["listenerCounts"],
        "intervalDelays": interval_delays,
    }))
}

#[test]
fn feed_route_fixtures_replay_exactly() -> TestResult {
    let records = load("feed_route.jsonl")?;
    if records.is_empty() {
        return Err("feed_route.jsonl has no records".into());
    }
    for record in &records {
        let name = str_field(record, "name")?;
        let broker = MemoryBroker::new();
        let actual = run_case(record, &broker)?;
        ensure_eq(name, &actual, &expected_outcome(record)?)?;
    }
    Ok(())
}
