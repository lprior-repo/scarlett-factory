use std::collections::HashMap;
use std::error::Error;

use chrono::{DateTime, Utc};
use scarlett_runtime::boards::Board;
use scarlett_runtime::boards::decl::{BoardDecl, PhaseDecl};
use scarlett_runtime::processors::js::Thrown;
use scarlett_runtime::processors::sessions::scope::{Caller, ControllerContext, ScopeInput};
use scarlett_runtime::processors::sessions::store::{
    Notification, RunBinding, SessionRow, SessionsStore, WorkItem,
};
use scarlett_runtime::processors::sessions::{SessionsInput, compute_state_signal};
use scarlett_runtime::sessions::Visibility;
use serde_json::{Value, json};

const VECTORS: &str = include_str!("vectors/sessions-vectors.json");
const ORG: &str = "local";

fn instant(value: Option<&Value>) -> Option<DateTime<Utc>> {
    value
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn rows<'a>(world: &'a Value, key: &str) -> &'a [Value] {
    world
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

struct Fake<'a> {
    world: &'a Value,
    sessions: Vec<SessionRow>,
    items: Vec<WorkItem>,
    bindings: Vec<RunBinding>,
    boards: HashMap<String, Board>,
}

impl<'a> Fake<'a> {
    fn new(world: &'a Value) -> Result<Self, Box<dyn Error>> {
        let sessions = rows(world, "sessions").iter().map(session_row).collect();
        let items = rows(world, "workItems").iter().map(work_item).collect();
        let bindings = rows(world, "runBindings").iter().map(run_binding).collect();
        let mut boards = HashMap::new();
        boards.insert("work".to_owned(), board("work", "doing", "done")?);
        boards.insert("review".to_owned(), board("review", "review", "merged")?);
        Ok(Self {
            world,
            sessions,
            items,
            bindings,
            boards,
        })
    }

    fn map_list(&self, key: &str, id: &str) -> Vec<String> {
        self.world
            .get(key)
            .and_then(|map| map.get(id))
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn set_contains(&self, key: &str, id: &str) -> bool {
        rows(self.world, key)
            .iter()
            .any(|value| value.as_str() == Some(id))
    }
}

fn session_row(value: &Value) -> SessionRow {
    SessionRow {
        session_id: text(value, "sessionId").unwrap_or_default(),
        org_id: ORG.to_owned(),
        user_id: text(value, "userId").unwrap_or_default(),
        factory_project_id: text(value, "factoryProjectId"),
        branch: text(value, "branch"),
        origin_session_id: text(value, "originSessionId"),
        origin_thread_id: text(value, "originThreadId"),
        visibility: if text(value, "visibility").as_deref() == Some("private") {
            Visibility::Private
        } else {
            Visibility::Org
        },
        title: value.get("title").filter(|title| !title.is_null()).cloned(),
        origin_muted_at: instant(value.get("originMutedAt")),
        updated_at: instant(value.get("updatedAt")).unwrap_or_default(),
    }
}

fn work_item(value: &Value) -> WorkItem {
    WorkItem {
        id: text(value, "id").unwrap_or_default(),
        title: value.get("title").cloned(),
        board: value.get("board").cloned(),
        stages: value
            .get("stages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        updated_at: instant(value.get("updatedAt")).unwrap_or_default(),
        work_item_metadata: value
            .get("workItem")
            .and_then(|item| item.get("metadata"))
            .cloned(),
        card_metadata: value.get("metadata").cloned(),
    }
}

fn run_binding(value: &Value) -> RunBinding {
    RunBinding {
        work_item_id: text(value, "workItemId").unwrap_or_default(),
        session_id: text(value, "sessionId").unwrap_or_default(),
        thread_id: text(value, "threadId").unwrap_or_default(),
        role: text(value, "role").unwrap_or_default(),
        active: text(value, "status").as_deref() == Some("active"),
    }
}

fn notification(value: &Value) -> Notification {
    Notification {
        kind: text(value, "kind").unwrap_or_default(),
        created_at: instant(value.get("createdAt")).unwrap_or_default(),
        source_id: text(value, "sourceId"),
        attributes: value
            .get("attributes")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn board(id: &str, working: &str, terminal: &str) -> Result<Board, Box<dyn Error>> {
    let phase = |name: &str, kind: &str| PhaseDecl {
        name: Some(name.to_owned()),
        kind: kind.to_owned(),
        ..PhaseDecl::default()
    };
    let decl = BoardDecl {
        id: id.to_owned(),
        name: Some(id.to_owned()),
        title: None,
        description: None,
        transition_policy: None,
        initial_phase: "start".to_owned(),
        source_closed: None,
        phases: vec![
            ("start".to_owned(), phase("start", "resting")),
            (working.to_owned(), phase(working, "working")),
            (terminal.to_owned(), phase(terminal, "terminal")),
        ],
        tools: None,
        events: None,
    };
    Ok(Board::define(&decl)?)
}

impl SessionsStore for Fake<'_> {
    fn session_by_id(&self, session_id: &str) -> Result<Option<SessionRow>, Thrown> {
        Ok(self
            .sessions
            .iter()
            .find(|row| row.session_id == session_id)
            .cloned())
    }

    fn project_exists(&self, _org_id: &str, project_id: &str) -> Result<bool, Thrown> {
        Ok(self.set_contains("projects", project_id))
    }

    fn has_run_binding(
        &self,
        _org: &str,
        _project: &str,
        session_id: &str,
    ) -> Result<bool, Thrown> {
        Ok(self
            .bindings
            .iter()
            .any(|binding| binding.session_id == session_id))
    }

    fn sessions_by_origin(&self, _org: &str, origin: &str) -> Result<Vec<SessionRow>, Thrown> {
        Ok(self
            .sessions
            .iter()
            .filter(|row| row.origin_session_id.as_deref() == Some(origin))
            .cloned()
            .collect())
    }

    fn is_running(&self, session_id: &str) -> Result<bool, Thrown> {
        Ok(self.set_contains("running", session_id))
    }

    fn is_parked(&self, session_id: &str) -> Result<bool, Thrown> {
        Ok(self.set_contains("parked", session_id))
    }

    fn last_activity(&self, thread_id: &str) -> Result<Option<DateTime<Utc>>, Thrown> {
        Ok(self
            .world
            .get("lastActivity")
            .and_then(|map| map.get(thread_id))
            .and_then(|at| instant(Some(at))))
    }

    fn active_run_binding(
        &self,
        _org: &str,
        _project: &str,
        session_id: &str,
    ) -> Result<Option<RunBinding>, Thrown> {
        Ok(self
            .bindings
            .iter()
            .find(|binding| binding.session_id == session_id && binding.active)
            .cloned())
    }

    fn subscriber_sessions(&self, _org: &str, work_item_id: &str) -> Result<Vec<String>, Thrown> {
        Ok(self.map_list("subscribers", work_item_id))
    }

    fn item_for_project(
        &self,
        _org: &str,
        _project: &str,
        work_item_id: &str,
    ) -> Result<Option<WorkItem>, Thrown> {
        Ok(self
            .items
            .iter()
            .find(|item| item.id == work_item_id)
            .cloned())
    }

    fn items_by_ids(
        &self,
        _org: &str,
        _project: &str,
        ids: &[String],
    ) -> Result<Vec<WorkItem>, Thrown> {
        Ok(self
            .items
            .iter()
            .filter(|item| ids.contains(&item.id))
            .cloned()
            .collect())
    }

    fn run_bindings(
        &self,
        _org: &str,
        _project: &str,
        work_item_ids: &[String],
    ) -> Result<Vec<RunBinding>, Thrown> {
        Ok(self
            .bindings
            .iter()
            .filter(|binding| work_item_ids.contains(&binding.work_item_id))
            .cloned()
            .collect())
    }

    fn session_subscriptions(
        &self,
        _org: &str,
        _project: &str,
        session_id: &str,
    ) -> Result<Vec<String>, Thrown> {
        Ok(self.map_list("sessionSubscriptions", session_id))
    }

    fn notifications(&self, thread_id: &str) -> Result<Vec<Notification>, Thrown> {
        let Some(map) = self.world.get("notifications").filter(|map| !map.is_null()) else {
            return Ok(Vec::new());
        };
        Ok(map
            .get(thread_id)
            .and_then(Value::as_array)
            .map(|list| list.iter().map(notification).collect())
            .unwrap_or_default())
    }

    fn boards(&self, _org: &str, _project: &str) -> Result<HashMap<String, Board>, Thrown> {
        Ok(self.boards.clone())
    }
}

fn controller(value: &Value) -> Option<ControllerContext> {
    if value.is_null() {
        return None;
    }
    Some(ControllerContext {
        session_id: text(value, "sessionId"),
        resource_id: text(value, "resourceId"),
        thread_id: text(value, "threadId"),
    })
}

fn same_json(got: &Value, want: &Value) -> bool {
    format!("{got}") == format!("{want}")
}

#[test]
fn sessions_vectors_match_dist() -> Result<(), Box<dyn Error>> {
    let vectors: Value = serde_json::from_str(VECTORS)?;
    let cases = vectors["cases"].as_array().ok_or("no cases")?;
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        let case_world = &case["world"];
        let case_now = case["now"].as_str().ok_or("now")?;
        let case_controller = &case["controller"];
        let mut last_key: Option<String> = None;
        let calls = case["calls"].as_array().ok_or("calls")?;
        let signals = case["signals"].as_array().ok_or("signals")?;
        assert_eq!(
            calls.len(),
            signals.len(),
            "{name}: calls and signals differ in length"
        );
        for (call, want) in calls.iter().zip(signals) {
            let world = if call.get("world").is_some() {
                &call["world"]
            } else {
                case_world
            };
            let now = call.get("now").and_then(Value::as_str).unwrap_or(case_now);
            let controller_value = call.get("controller").unwrap_or(case_controller);
            let has_base = call["hasBase"].as_bool() == Some(true);
            let fake = Fake::new(world)?;
            let previous = last_key.clone().map(Value::String);
            let input = SessionsInput {
                scope: ScopeInput {
                    controller: controller(controller_value),
                    caller: Caller::Known {
                        org_id: ORG.to_owned(),
                        user_id: "local".to_owned(),
                    },
                },
                now_ms: DateTime::parse_from_rfc3339(now)?.timestamp_millis(),
                has_base,
                previous: previous.as_ref(),
            };
            let got = match compute_state_signal(&fake, &input) {
                Err(_) => json!({ "threw": true }),
                Ok(None) => Value::Null,
                Ok(Some(signal)) => signal.to_json(),
            };
            if let Some(key) = got.get("cacheKey").and_then(Value::as_str) {
                last_key = Some(key.to_owned());
            }
            if !same_json(&got, want) {
                return Err(format!("{name}: got {got}\nwant {want}").into());
            }
        }
    }
    Ok(())
}
