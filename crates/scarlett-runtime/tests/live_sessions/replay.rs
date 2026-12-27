use std::convert::Infallible;
use std::error::Error;

use scarlett_runtime::live_sessions::live_sessions::{
    LiveEvent, LiveSession, LiveSessions, Parked, PendingSuspension,
};
use scarlett_runtime::live_sessions::org_seed::{
    OrgState, OrgUpdates, SessionOrgStore, has_resolved_org, plan_org_seed,
    read_request_context_org_id, seed_session_org,
};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn load(name: &str) -> Result<Value, Box<dyn Error>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/live_sessions/fixtures")
        .join(name);
    Ok(crate::fixture_yaml::read(path)?)
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("fixture missing array `{key}`").into())
}

fn project(actual: &Value, expected: &Value) -> Value {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => {
            let mut out = Map::new();
            for key in expected.keys() {
                if let Some(value) = actual.get(key) {
                    out.insert(key.clone(), project(value, &expected[key]));
                }
            }
            Value::Object(out)
        }
        _ => actual.clone(),
    }
}

struct FakeLive {
    id: String,
    running: bool,
    thread: Option<String>,
    project: Option<String>,
    pending: Vec<PendingSuspension>,
}

impl FakeLive {
    fn new(id: &str, thread: &str, project: &str) -> Self {
        Self {
            id: id.to_owned(),
            running: false,
            thread: Some(thread.to_owned()),
            project: Some(project.to_owned()),
            pending: Vec::new(),
        }
    }

    fn suspend(&mut self, tool_call_id: &str, tool_name: &str) {
        self.pending.push(PendingSuspension {
            tool_call_id: tool_call_id.to_owned(),
            tool_name: tool_name.to_owned(),
        });
    }

    fn resolve(&mut self, tool_call_id: &str) {
        self.pending
            .retain(|pending| pending.tool_call_id != tool_call_id);
    }
}

impl LiveSession for FakeLive {
    fn id(&self) -> &str {
        &self.id
    }
    fn is_running(&self) -> bool {
        self.running
    }
    fn thread_id(&self) -> Option<String> {
        self.thread.clone()
    }
    fn project_id(&self) -> Option<String> {
        self.project.clone()
    }
    fn pending_suspensions(&self) -> Vec<PendingSuspension> {
        self.pending.clone()
    }
}

fn parked_json(parked: Option<Parked>) -> Value {
    match parked {
        None => Value::Null,
        Some(run) => json!({"toolName": run.tool_name, "suspendedAt": run.suspended_at}),
    }
}

fn snapshot(registry: &LiveSessions<FakeLive>, label: &str, notify: bool) -> Value {
    let parked_in: Vec<Value> = registry
        .parked_in("p1")
        .into_iter()
        .map(|entry| json!({"sessionId": entry.session_id, "run": parked_json(Some(entry.run))}))
        .collect();
    json!({
        "label": label,
        "notify": notify,
        "parked": {"a": parked_json(registry.parked("a")), "b": parked_json(registry.parked("b"))},
        "running": {"a": registry.is_running("a"), "b": registry.is_running("b")},
        "onThread": {
            "t1": registry.session_on_thread("t1"),
            "t2": registry.session_on_thread("t2"),
            "t3": registry.session_on_thread("t3"),
        },
        "parkedInP": parked_in,
    })
}

fn event_for(kind: &str) -> LiveEvent {
    match kind {
        "agent_end_suspended" => LiveEvent::AgentEnd { suspended: true },
        "agent_end_complete" => LiveEvent::AgentEnd { suspended: false },
        "thread_changed" => LiveEvent::RunMayHaveChanged,
        _ => LiveEvent::Other,
    }
}

fn live_steps() -> Vec<Value> {
    let mut registry = LiveSessions::new();
    registry.track(FakeLive::new("a", "t1", "p1"), 1000);
    registry.track(FakeLive::new("b", "t2", "p1"), 1100);
    let mut steps = Vec::new();
    let mut step = |registry: &LiveSessions<FakeLive>, label: &str, notify: bool| {
        steps.push(snapshot(registry, label, notify));
    };
    if let Some(a) = registry.session_mut("a") {
        a.running = true;
        a.suspend("c1", "askUser");
    }
    let notify = registry.on_event(
        "a",
        &LiveEvent::ToolSuspended {
            tool_call_id: "c1".into(),
        },
        2000,
    );
    step(&registry, "tool_suspended c1 at 2000", notify);
    if let Some(a) = registry.session_mut("a") {
        a.suspend("c0", "approve");
    }
    let notify = registry.on_event(
        "a",
        &LiveEvent::ToolSuspended {
            tool_call_id: "c0".into(),
        },
        2000,
    );
    step(&registry, "tool_suspended c0 same ms", notify);
    let notify = registry.on_event("a", &event_for("message_update"), 2500);
    step(&registry, "message_update ignored", notify);
    let notify = registry.on_event("a", &event_for("agent_end_suspended"), 2600);
    step(&registry, "agent_end suspended", notify);
    if let Some(a) = registry.session_mut("a") {
        a.resolve("c0");
    }
    let notify = registry.on_event(
        "a",
        &LiveEvent::ToolSuspensionCancelled {
            tool_call_id: "c0".into(),
        },
        2700,
    );
    step(&registry, "tool_suspension_cancelled c0", notify);
    if let Some(a) = registry.session_mut("a") {
        a.pending.clear();
        a.running = false;
    }
    let notify = registry.on_event("a", &event_for("agent_end_complete"), 3000);
    step(&registry, "agent_end done", notify);
    if let Some(a) = registry.session_mut("a") {
        a.thread = Some("t3".into());
    }
    let notify = registry.on_event("a", &event_for("thread_changed"), 3100);
    step(&registry, "thread_changed", notify);
    let notify = registry.on_event("b", &event_for("text_delta"), 3200);
    step(&registry, "text_delta ignored", notify);
    if let Some(b) = registry.session_mut("b") {
        b.suspend("z", "q");
    }
    let notify = registry.on_event(
        "b",
        &LiveEvent::ToolSuspended {
            tool_call_id: "z".into(),
        },
        3300,
    );
    step(&registry, "b suspended, seen-at fallback unused", notify);
    registry.untrack("b");
    step(&registry, "deleted b", true);
    steps
}

#[test]
fn live_session_steps_match_capture() -> TestResult {
    let fixture = load("live_sessions.yaml")?;
    let expected = array(&fixture, "steps")?;
    let actual = live_steps();
    assert_eq!(actual.len(), expected.len());
    for (case, step) in expected.iter().zip(&actual) {
        assert_eq!(project(step, case), *case, "step {}", case["label"]);
    }
    Ok(())
}

fn org_state(value: &Value) -> OrgState {
    OrgState {
        factory_org_id: value
            .get("factoryOrgId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        factory_org_unresolved: value.get("factoryOrgUnresolved").and_then(Value::as_bool),
    }
}

fn updates_json(updates: &OrgUpdates) -> Value {
    let mut out = Map::new();
    if let Some(id) = &updates.factory_org_id {
        out.insert("factoryOrgId".into(), json!(id));
    }
    if let Some(unresolved) = updates.factory_org_unresolved {
        out.insert("factoryOrgUnresolved".into(), json!(unresolved));
    }
    Value::Object(out)
}

struct OrgStore {
    state: OrgState,
    sets: Vec<Value>,
}

impl SessionOrgStore for OrgStore {
    type Error = Infallible;

    fn read_org_state(&self) -> Result<OrgState, Infallible> {
        Ok(self.state.clone())
    }

    fn write_org_state(&mut self, updates: &OrgUpdates) -> Result<(), Infallible> {
        self.sets.push(updates_json(updates));
        Ok(())
    }
}

#[test]
fn org_seed_matches_capture() -> TestResult {
    let fixture = load("org_seed.yaml")?;
    for case in array(&fixture, "readOrg")? {
        let user = match &case["requestContextUser"] {
            Value::String(text) if text == "absent" => None,
            other => Some(other),
        };
        assert_eq!(json!(read_request_context_org_id(user)), case["readOrgId"]);
    }
    for case in array(&fixture, "hasResolved")? {
        let org = case["orgId"].as_str();
        assert_eq!(json!(has_resolved_org(org)), case["hasResolved"]);
    }
    for case in array(&fixture, "seed")? {
        let mut store = OrgStore {
            state: org_state(&case["state"]),
            sets: Vec::new(),
        };
        let org = case["orgId"].as_str();
        seed_session_org(&mut store, org)?;
        assert_eq!(json!(store.sets), case["sets"], "seed {}", case["state"]);
        assert_eq!(
            plan_org_seed(&org_state(&case["state"]), org).is_some(),
            !store.sets.is_empty()
        );
    }
    Ok(())
}
