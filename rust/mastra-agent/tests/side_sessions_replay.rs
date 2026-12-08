#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/side_sessions.json`, captured from the installed dist's real
//! `listSideSessions` against recording fakes: each case runs the ported store-read
//! orchestration over a recording world scripted from the capture, and both the
//! produced listing and the port call journal must match the real dist exactly.
//! Capture method: rust/MAP.md ("side sessions list").

use std::cell::RefCell;

use chrono::{DateTime, SecondsFormat, Utc};
use mastra_agent::side_sessions::{
    OptionalWiring, OriginSessionRow, ProjectWorkItem, RunBinding, SessionNotification,
    SideSessionPorts, SideSessionScope, list_side_sessions,
};
use mastra_agent::store_error::StoreError;
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/side_sessions.json");
const EXPECTED_CASE_COUNT: usize = 13;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture parses")
}

fn cases(fixture: &Value) -> &[Value] {
    fixture["cases"].as_array().map_or(&[], Vec::as_slice)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|field| field.as_str())
        .map(str::to_owned)
}

fn instant(stamp: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(stamp)
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default()
}

fn instant_field(value: &Value, key: &str) -> DateTime<Utc> {
    text(value, key).map_or_else(DateTime::default, |stamp| instant(&stamp))
}

fn iso_timestamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn flag_map(value: &Value) -> Vec<(String, bool)> {
    value
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(id, flag)| (id.clone(), flag.as_bool().unwrap_or_default()))
                .collect()
        })
        .unwrap_or_default()
}

fn answer_map(value: &Value) -> Vec<(String, Option<String>)> {
    value
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(id, answer)| (id.clone(), answer.as_str().map(str::to_owned)))
                .collect()
        })
        .unwrap_or_default()
}

/// Window records carry `fromSession` directly; pre-read option records carry it as
/// the `attributes["from-session"]` the original reads. Both shapes parse here.
fn parse_record(value: &Value) -> SessionNotification {
    let from_session = value
        .get("attributes")
        .and_then(|attributes| attributes.get("from-session"))
        .and_then(|session| session.as_str())
        .map(str::to_owned)
        .or_else(|| text(value, "fromSession"));
    SessionNotification {
        kind: text(value, "kind").unwrap_or_default(),
        created_at: instant_field(value, "createdAt"),
        from_session,
    }
}

fn parse_row(value: &Value) -> OriginSessionRow {
    OriginSessionRow {
        session_id: text(value, "sessionId").unwrap_or_default(),
        title: text(value, "title"),
        factory_project_id: text(value, "factoryProjectId").unwrap_or_else(|| "proj-1".to_owned()),
        origin_muted_at: value
            .get("originMutedAt")
            .and_then(|stamp| stamp.as_str())
            .map(instant),
        updated_at: instant_field(value, "updatedAt"),
    }
}

fn parse_item(value: &Value) -> ProjectWorkItem {
    ProjectWorkItem {
        id: text(value, "id").unwrap_or_default(),
        stages: value["stages"].as_array().map_or_else(Vec::new, |stages| {
            stages
                .iter()
                .filter_map(|stage| stage.as_str())
                .map(str::to_owned)
                .collect()
        }),
        work_item_metadata: value
            .get("workItem")
            .and_then(|work_item| work_item.get("metadata"))
            .cloned(),
        metadata: value.get("metadata").cloned(),
    }
}

fn parse_scope(value: &Value) -> SideSessionScope {
    SideSessionScope {
        org_id: text(value, "orgId").unwrap_or_default(),
        thread_id: text(value, "threadId").unwrap_or_default(),
        session_id: text(value, "sessionId").unwrap_or_default(),
        factory_project_id: text(value, "factoryProjectId").unwrap_or_default(),
    }
}

fn parse_wiring(value: &Value) -> OptionalWiring {
    OptionalWiring {
        notifications: value["notifications"].as_bool().unwrap_or_default(),
        parked: value["parked"].as_bool().unwrap_or_default(),
        model: value["model"].as_bool().unwrap_or_default(),
    }
}

/// The recording world a case scripts: it answers from the capture's world and
/// journals every port call in the order the original makes them.
struct World {
    wiring: OptionalWiring,
    records: Vec<SessionNotification>,
    rows: Vec<OriginSessionRow>,
    running: Vec<(String, bool)>,
    parked: Vec<(String, bool)>,
    bindings: Vec<(String, Option<String>)>,
    items: Vec<(String, ProjectWorkItem)>,
    models: Vec<(String, Option<String>)>,
    thrown: Option<String>,
    journal: RefCell<Vec<Value>>,
}

fn world_of(case: &Value) -> World {
    let world = &case["world"];
    let items = world["items"]
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(id, item)| (id.clone(), parse_item(item)))
                .collect()
        })
        .unwrap_or_default();
    World {
        wiring: parse_wiring(&world["wiring"]),
        records: world["records"]
            .as_array()
            .map_or_else(Vec::new, |records| {
                records.iter().map(parse_record).collect()
            }),
        rows: world["rows"]
            .as_array()
            .map(|rows| rows.iter().map(parse_row).collect())
            .unwrap_or_default(),
        running: flag_map(&world["running"]),
        parked: flag_map(&world["parked"]),
        bindings: answer_map(&world["bindings"]),
        items,
        models: answer_map(&world["models"]),
        thrown: text(world, "thrown"),
        journal: RefCell::new(Vec::new()),
    }
}

fn journalled_record(record: &SessionNotification) -> Value {
    json!({
        "kind": record.kind,
        "createdAt": iso_timestamp(record.created_at),
        "attributes": { "from-session": record.from_session },
    })
}

fn journalled_row(row: &OriginSessionRow) -> Value {
    json!({
        "sessionId": row.session_id,
        "title": row.title,
        "factoryProjectId": row.factory_project_id,
        "originMutedAt": row.origin_muted_at.map(iso_timestamp),
        "updatedAt": iso_timestamp(row.updated_at),
    })
}

fn journalled_item(item: &ProjectWorkItem) -> Value {
    json!({
        "id": item.id,
        "stages": item.stages,
        "workItem": { "metadata": item.work_item_metadata },
        "metadata": item.metadata,
    })
}

impl SideSessionPorts for World {
    fn optional_wiring(&self) -> OptionalWiring {
        self.wiring
    }

    fn list_notifications(
        &mut self,
        thread_id: &str,
        source: &str,
        limit: i64,
    ) -> Result<Vec<SessionNotification>, StoreError> {
        self.journal.borrow_mut().push(json!({
            "call": "notifications.listNotifications",
            "args": { "threadId": thread_id, "source": source, "limit": limit },
            "result": self
                .records
                .iter()
                .map(journalled_record)
                .collect::<Vec<_>>(),
        }));
        Ok(self.records.clone())
    }

    fn list_by_origin(
        &mut self,
        org_id: &str,
        origin_session_id: &str,
    ) -> Result<Vec<OriginSessionRow>, StoreError> {
        let args = json!({ "orgId": org_id, "originSessionId": origin_session_id });
        if let Some(message) = &self.thrown {
            self.journal.borrow_mut().push(json!({
                "call": "sessions.listByOrigin",
                "args": args,
                "result": null,
                "thrown": message,
            }));
            return Err(StoreError::named("StoreError", message.clone()));
        }
        self.journal.borrow_mut().push(json!({
            "call": "sessions.listByOrigin",
            "args": args,
            "result": self.rows.iter().map(journalled_row).collect::<Vec<_>>(),
        }));
        Ok(self.rows.clone())
    }

    fn is_running(&mut self, session_id: &str) -> Result<bool, StoreError> {
        let result = self
            .running
            .iter()
            .find(|(id, _)| id == session_id)
            .is_some_and(|(_, running)| *running);
        self.journal.borrow_mut().push(json!({
            "call": "isRunning",
            "args": [session_id],
            "result": result,
        }));
        Ok(result)
    }

    fn is_parked(&mut self, session_id: &str) -> Result<bool, StoreError> {
        let result = self
            .parked
            .iter()
            .find(|(id, _)| id == session_id)
            .is_some_and(|(_, parked)| *parked);
        self.journal.borrow_mut().push(json!({
            "call": "isParked",
            "args": [session_id],
            "result": result,
        }));
        Ok(result)
    }

    fn find_active_run_binding(
        &mut self,
        org_id: &str,
        factory_project_id: &str,
        session_id: &str,
    ) -> Result<Option<RunBinding>, StoreError> {
        let work_item_id = self
            .bindings
            .iter()
            .find(|(id, _)| id == session_id)
            .and_then(|(_, work_item_id)| work_item_id.clone());
        self.journal.borrow_mut().push(json!({
            "call": "workItems.findActiveRunBindingForSession",
            "args": {
                "orgId": org_id,
                "factoryProjectId": factory_project_id,
                "sessionId": session_id,
            },
            "result": work_item_id.as_ref().map(|id| json!({ "workItemId": id })),
        }));
        Ok(work_item_id.map(|work_item_id| RunBinding { work_item_id }))
    }

    fn get_for_project(
        &mut self,
        org_id: &str,
        factory_project_id: &str,
        work_item_id: &str,
    ) -> Result<Option<ProjectWorkItem>, StoreError> {
        let item = self
            .items
            .iter()
            .find(|(id, _)| id == work_item_id)
            .map(|(_, item)| item.clone());
        self.journal.borrow_mut().push(json!({
            "call": "workItems.getForProject",
            "args": [org_id, factory_project_id, work_item_id],
            "result": item.as_ref().map(journalled_item),
        }));
        Ok(item)
    }

    fn session_model(&mut self, session_id: &str) -> Result<Option<String>, StoreError> {
        let model = self
            .models
            .iter()
            .find(|(id, _)| id == session_id)
            .and_then(|(_, model)| model.clone());
        self.journal.borrow_mut().push(json!({
            "call": "model",
            "args": [session_id],
            "result": model,
        }));
        Ok(model)
    }
}

fn run_case(case: &Value) -> (World, Value) {
    let mut world = world_of(case);
    let scope = parse_scope(&case["scope"]);
    let records = case["options"]["records"]
        .as_array()
        .map(|records| records.iter().map(parse_record).collect());
    let result = list_side_sessions(&mut world, &scope, records).map_or_else(
        |error| {
            json!({
                "ok": false,
                "error": { "name": error.name, "message": error.message },
            })
        },
        |rows| json!({ "ok": true, "value": rows }),
    );
    (world, result)
}

#[test]
fn captured_from_matches_installed_dist() {
    let from = &fixture()["capturedFrom"];
    assert_eq!(from["package"], "@mastra/factory");
    assert_eq!(from["driver"], "tests/capture_side_sessions.mjs");
    assert!(
        from["version"]
            .as_str()
            .is_some_and(|version| !version.is_empty())
    );
    assert!(
        from["runtime"]
            .as_str()
            .is_some_and(|runtime| runtime.starts_with("node v"))
    );
    let files = from["files"].as_array().map_or_else(Vec::new, Vec::clone);
    assert!(!files.is_empty());
    for file in files {
        assert!(
            file.as_str()
                .is_some_and(|file| file.starts_with("dist/") && file.ends_with(".js")),
            "captured file {file:?} is not an installed dist module"
        );
    }
}

#[test]
fn listed_rows_match_original() {
    let fixture = fixture();
    let cases = cases(&fixture);
    assert_eq!(cases.len(), EXPECTED_CASE_COUNT);
    assert_eq!(
        fixture["caseCount"].as_u64(),
        u64::try_from(cases.len()).ok(),
        "caseCount disagrees with the recorded cases",
    );
    for case in cases {
        let (_, result) = run_case(case);
        assert_eq!(result, case["expected"], "case {}", case["name"]);
    }
}

#[test]
fn port_call_journal_matches_original() {
    let fixture = fixture();
    for case in cases(&fixture) {
        let (world, _) = run_case(case);
        assert_eq!(
            world.journal.borrow().as_slice(),
            case["calls"].as_array().map_or(&[][..], Vec::as_slice),
            "journal for case {}",
            case["name"],
        );
    }
}
