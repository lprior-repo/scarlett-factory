//! Drive a Factory feeder against loopback Factory fixtures and a fake `bd`.
//!
//! Usage: feeder-worker-replay [--oracle NODE_BIN] ENTRY [SCENARIO [WORKER_ARGS...]]
//!
//! - ENTRY is executed directly (native worker binary). With `--oracle NODE_BIN`,
//!   ENTRY is a TypeScript worker entry run through NODE_BIN instead. Node is
//!   never used otherwise.
//! - ENTRY `bd` runs the fake bead tracker: the worker reaches it through PATH.
//! - Requires SCARLETT_PARITY_FEEDER=yes (run from `rust/parity/run-worker.sh`).

use serde_json::{json, Value};
use std::collections::HashSet;
use std::env;
use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

const USAGE: &str =
    "usage: feeder-worker-replay [--oracle NODE_BIN] ENTRY [SCENARIO [WORKER_ARGS...]]";
// Mirrors src/mastra/work-models.ts.
const WORK_PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const LANE_3090_PROJECT: &str = "30903090-439f-4a78-b524-c13801228534";
const LEGACY_WORK_PROJECT: &str = "21db83eb-7ae8-4284-a973-e454bb48c0ef";
const WORK_MODELS: [&str; 2] = [
    "local-5090/qwen3.8-27b-uncensored",
    "local-3090/qwen3.8-27b-uncensored",
];
const START: &str = "2025-01-01T00:00:00.000Z";
const NEXT_DAY: &str = "2025-01-02T00:00:00.000Z";
const ROUTE: &str = "Pull requests go to Review";
const ACTOR: &str = "scarlett-factory";

fn work() -> String {
    format!("/web/factory/projects/{WORK_PROJECT}")
}
fn lane_3090() -> String {
    format!("/web/factory/projects/{LANE_3090_PROJECT}")
}

fn project_path(project_id: &str) -> String {
    format!("/web/factory/projects/{project_id}")
}

fn merge_into(target: &mut Value, source: &Value) {
    if let (Some(target), Some(source)) = (target.as_object_mut(), source.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
}

fn with(mut base: Value, extra: Value) -> Value {
    merge_into(&mut base, &extra);
    base
}

fn bead(id: &str, extra: Value) -> Value {
    with(
        json!({"id": id, "title": format!("Fixture {id}"), "status": "open",
            "issue_type": "task", "priority": 1, "created_at": START}),
        extra,
    )
}

fn card(id: &str, stage: &str, extra: Value) -> Value {
    with(
        json!({"id": format!("card-{id}"), "title": format!("[{id}] Fixture {id}"),
            "revision": 7, "stages": [stage],
            "stageHistory": [{"stage": stage, "enteredAt": NEXT_DAY}]}),
        extra,
    )
}

struct Fixtures {
    beads: Vec<Value>,
    current: Vec<Value>,
    lane_3090: Vec<Value>,
    legacy: Vec<Value>,
    decisions: Vec<Value>,
    lane_3090_decisions: Vec<Value>,
}

fn fixtures(scenario: &str) -> Fixtures {
    let [first, second] = WORK_MODELS;
    let claimed = json!({"assignee": ACTOR, "status": "in_progress"});
    if scenario == "create-failure" {
        return Fixtures {
            beads: vec![bead("vb-create", json!({}))],
            current: vec![],
            lane_3090: vec![],
            legacy: vec![],
            decisions: vec![],
            lane_3090_decisions: vec![],
        };
    }
    if scenario == "dispatch" {
        return Fixtures {
            beads: vec![
                bead("vb-later", json!({"created_at": NEXT_DAY})),
                bead("vb-legacy", json!({"priority": 0})),
                bead("vb-owner", json!({"assignee": "Lewis"})),
                bead("vb-epic", json!({"issue_type": "epic", "priority": 0})),
                bead(
                    "vb-fresh",
                    json!({"priority": 0, "description": "A real fixture description.  "}),
                ),
                bead(
                    "vb-held",
                    json!({"assignee": "Someone else", "priority": 0}),
                ),
                bead("vb-active", json!({"status": "in_progress"})),
            ],
            current: vec![card(
                "vb-active",
                "planning",
                json!({"metadata": {"workerModelId": first}}),
            )],
            lane_3090: vec![],
            legacy: vec![card("vb-legacy", "intake", json!({}))],
            decisions: vec![],
            lane_3090_decisions: vec![],
        };
    }
    if scenario == "settle" {
        return Fixtures {
            beads: ["vb-merged", "vb-canceled", "vb-done"]
                .iter()
                .map(|id| bead(id, claimed.clone()))
                .collect(),
            current: vec![
                card(
                    "vb-merged",
                    "done",
                    json!({"workItem": {"sources": [{
                        "sourceType": "pull-request",
                        "url": "https://example.test/pull/37",
                        "metadata": {"merged": true},
                    }]}}),
                ),
                card("vb-canceled", "canceled", json!({})),
            ],
            lane_3090: vec![],
            legacy: vec![card("vb-done", "done", json!({}))],
            decisions: vec![],
            lane_3090_decisions: vec![],
        };
    }
    let cases = [
        ("vb-transient", true, NEXT_DAY),
        ("vb-refused", true, NEXT_DAY),
        ("vb-nonretry", false, NEXT_DAY),
        ("vb-stale", true, START),
    ];
    let mut beads: Vec<Value> = cases
        .iter()
        .map(|(id, _, _)| bead(id, claimed.clone()))
        .collect();
    beads.push(bead("vb-intake", claimed));
    let mut current = vec![];
    let mut lane_3090 = vec![card(
        "vb-intake",
        "intake",
        json!({"metadata": {"workerModelId": second}}),
    )];
    let mut decisions = vec![];
    let mut lane_3090_decisions = vec![];
    cases
        .iter()
        .enumerate()
        .for_each(|(index, (id, can_retry, created_at))| {
            let model = if index % 2 == 0 { first } else { second };
            let item = card(id, "execute", json!({"metadata": {"workerModelId": model}}));
            let decision = json!({
                "id": format!("decision-{id}"), "workItemId": format!("card-{id}"),
                "role": "execute", "status": "failed", "failureCode": "runner-failed",
                "lastError": "Fixture runner error", "canRetry": can_retry,
                "createdAt": created_at,
            });
            if index % 2 == 0 {
                current.push(item);
                decisions.push(decision);
            } else {
                lane_3090.push(item);
                lane_3090_decisions.push(decision);
            }
        });
    Fixtures {
        beads,
        current,
        lane_3090,
        legacy: vec![],
        decisions,
        lane_3090_decisions,
    }
}

/// Returns the bead id when the external source names a `vb-…` bead.
fn bead_id(external: Option<&str>) -> Option<&str> {
    let id = external?.strip_prefix("beads:")?;
    let tail = id.strip_prefix("vb-")?;
    (!tail.is_empty()
        && tail
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.'))
    .then_some(id)
}

fn is_uuid_v4(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(part, len)| part.len() == len && part.bytes().all(|b| b.is_ascii_hexdigit()))
        && parts[2].starts_with('4')
        && matches!(
            parts[3].as_bytes()[0].to_ascii_lowercase(),
            b'8' | b'9' | b'a' | b'b'
        )
}

enum Reply {
    Body(Value),
    Fail(u16, &'static str),
}

fn patch_record(record: &mut Value, body: &Value) -> Reply {
    if body.get("expectedRevision") != record.get("revision") {
        return Reply::Fail(409, "fixture revision moved");
    }
    let mut changes = body.clone();
    if let Some(map) = changes.as_object_mut() {
        map.shift_remove("expectedRevision");
    }
    merge_into(record, &changes);
    let next = record["revision"].as_i64().unwrap_or_default() + 1;
    record["revision"] = json!(next);
    Reply::Body(json!({}))
}
fn patch_route(routes: &mut Value, project: &str, path: &str, body: &Value) -> Reply {
    let route_id = path.strip_prefix(&format!("{project}/intake-routes/"));
    let route = route_id.and_then(|id| {
        routes
            .as_array_mut()?
            .iter_mut()
            .find(|route| route["id"].as_str() == Some(id))
    });
    match route {
        Some(route) => patch_record(route, body),
        None => Reply::Fail(404, "unknown fixture API request"),
    }
}

fn decision_page(path: &str, project: &str, decisions: &[Value]) -> Reply {
    let first_page = path == format!("{project}/decisions?limit=50");
    let second_page = path == format!("{project}/decisions?limit=50&before=fixture-page-2");
    if !first_page && !second_page {
        return Reply::Fail(404, "unknown fixture API request");
    }
    let values: Vec<Value> = if first_page {
        decisions.iter().take(2).cloned().collect()
    } else {
        decisions.iter().skip(2).cloned().collect()
    };
    let mut page = json!({"decisions": values});
    if first_page && decisions.len() > 2 {
        page["nextCursor"] = json!("fixture-page-2");
    }
    Reply::Body(page)
}

struct Factory {
    scenario: String,
    project: Value,
    lane_3090_project: Option<Value>,
    repositories: Value,
    lane_3090_repositories: Value,
    connections: Vec<Value>,
    lane_3090_connections: Vec<Value>,
    board: Value,
    lane_3090_board: Value,
    intake_routes: Value,
    lane_3090_intake_routes: Value,
    current: Vec<Value>,
    lane_3090: Vec<Value>,
    legacy: Vec<Value>,
    decisions: Vec<Value>,
    lane_3090_decisions: Vec<Value>,
    transient_retried: bool,
    create_failed: bool,
}

impl Factory {
    fn new(scenario: &str, fixtures: Fixtures) -> Self {
        let gate =
            json!({"field": "pullRequest.fromFactory", "operator": "equals", "value": false});
        let draft = |value: bool| json!({"field": "pullRequest.draft", "operator": "equals", "value": value});
        let board = json!({"name": "Fixture Work", "revision": 3, "phases": [
            {"key": "planning", "kind": "working", "runner": {"instructions": "stale"},
                "exitTool": {"id": "submit_plan"}},
            {"key": "execute", "kind": "working", "runner": {"instructions": "stale",
                "goal": {"objective": "Build", "maxRuns": 2}}},
            {"key": "pr-review", "kind": "working", "runner": {"instructions": "stale",
                "model": "leave-in-place"},
                "outcomes": [{"key": "rest", "label": "Old review outcome", "to": "intake"}]},
        ]});
        let intake_routes = json!([
            {"id": "pull-route", "name": ROUTE, "revision": 5, "enabled": false,
                "when": {"operator": "OR", "conditions": [draft(false)]}},
            {"id": "outside-route", "name": "Pull requests from outside authors wait in Intake",
                "revision": 9, "enabled": false,
                "when": {"operator": "AND", "conditions": [gate, draft(true)]}},
        ]);
        Self {
            scenario: scenario.to_owned(),
            project: json!({"id": WORK_PROJECT, "name": "velvet-ballistics",
                "defaultModelId": null, "modelScope": "project"}),
            lane_3090_project: None,
            repositories: json!([{"projectRepositoryId": "fixture-repository", "setupCommand": null}]),
            lane_3090_repositories: json!([]),
            connections: vec![
                json!({"id": "base-connection", "integrationId": "fixture-integration",
                "installationId": "fixture-installation", "repositories": [{
                    "repositoryId": "fixture-repository"
                }]}),
            ],
            lane_3090_connections: vec![],
            board: board.clone(),
            lane_3090_board: board,
            intake_routes: intake_routes.clone(),
            lane_3090_intake_routes: intake_routes,
            current: fixtures.current,
            lane_3090: fixtures.lane_3090,
            legacy: fixtures.legacy,
            decisions: fixtures.decisions,
            lane_3090_decisions: fixtures.lane_3090_decisions,
            transient_retried: false,
            create_failed: false,
        }
    }

    fn handle(&mut self, method: &str, path: &str, body: &Value) -> Result<Reply, String> {
        let work = work();
        let lane = lane_3090();
        let legacy = project_path(LEGACY_WORK_PROJECT);
        if method == "GET" {
            if path == "/web/config/models" {
                let models: Vec<Value> = if self.scenario == "settle" {
                    vec![]
                } else if self.scenario == "create-failure" {
                    vec![json!({"id": WORK_MODELS[0]})]
                } else {
                    WORK_MODELS.iter().map(|id| json!({"id": id})).collect()
                };
                return Ok(Reply::Body(json!({"models": models})));
            }
            if path == "/web/factory/projects" {
                let mut projects = vec![self.project.clone()];
                projects.extend(self.lane_3090_project.clone());
                projects.push(json!({"id": LEGACY_WORK_PROJECT, "name": "legacy"}));
                return Ok(Reply::Body(json!({"projects": projects})));
            }
            if path == format!("{work}/source-control-connections") {
                return Ok(Reply::Body(json!({"connections": self.connections})));
            }
            if path == format!("{lane}/source-control-connections") {
                return Ok(Reply::Body(
                    json!({"connections": self.lane_3090_connections}),
                ));
            }
            if path == format!("{work}/environment") {
                return Ok(Reply::Body(
                    json!({"environment": {"repositories": self.repositories}}),
                ));
            }
            if path == format!("{lane}/environment") {
                return Ok(Reply::Body(
                    json!({"environment": {"repositories": self.lane_3090_repositories}}),
                ));
            }
            if path == format!("{work}/boards/work") {
                return Ok(Reply::Body(json!({"board": self.board})));
            }
            if path == format!("{lane}/boards/work") {
                return Ok(Reply::Body(json!({"board": self.lane_3090_board})));
            }
            if path == format!("{work}/intake-routes") {
                return Ok(Reply::Body(json!({"intakeRoutes": self.intake_routes})));
            }
            if path == format!("{lane}/intake-routes") {
                return Ok(Reply::Body(
                    json!({"intakeRoutes": self.lane_3090_intake_routes}),
                ));
            }
            if path == format!("{work}/work-items") {
                return Ok(Reply::Body(json!({"workItems": self.current})));
            }
            if path == format!("{lane}/work-items") {
                return Ok(Reply::Body(json!({"workItems": self.lane_3090})));
            }
            if path == format!("{legacy}/work-items") {
                return Ok(Reply::Body(json!({"workItems": self.legacy})));
            }
            if path.starts_with(&format!("{work}/decisions?")) {
                return Ok(decision_page(path, &work, &self.decisions));
            }
            if path.starts_with(&format!("{lane}/decisions?")) {
                return Ok(decision_page(path, &lane, &self.lane_3090_decisions));
            }
        }
        if method == "PATCH" {
            if path == work {
                merge_into(&mut self.project, body);
                return Ok(Reply::Body(json!({})));
            }
            if path == lane {
                if let Some(project) = &mut self.lane_3090_project {
                    merge_into(project, body);
                    return Ok(Reply::Body(json!({})));
                }
            }
            if path == format!("{work}/environment") || path == format!("{lane}/environment") {
                let target = if path.starts_with(&lane) {
                    &mut self.lane_3090_repositories
                } else {
                    &mut self.repositories
                };
                if let Some(repositories) = body["repositories"].as_array() {
                    repositories.iter().for_each(|patch| {
                        if let Some(existing) = target.as_array_mut().and_then(|items| {
                            items.iter_mut().find(|item| {
                                item["projectRepositoryId"] == patch["projectRepositoryId"]
                            })
                        }) {
                            merge_into(existing, patch);
                        }
                    });
                }
                return Ok(Reply::Body(json!({})));
            }
            if path == format!("{work}/boards/work") {
                return Ok(patch_record(&mut self.board, body));
            }
            if path == format!("{lane}/boards/work") {
                return Ok(patch_record(&mut self.lane_3090_board, body));
            }
            if path.starts_with(&format!("{work}/intake-routes/")) {
                return Ok(patch_route(&mut self.intake_routes, &work, path, body));
            }
            if path.starts_with(&format!("{lane}/intake-routes/")) {
                return Ok(patch_route(
                    &mut self.lane_3090_intake_routes,
                    &lane,
                    path,
                    body,
                ));
            }
        }
        if method == "POST" {
            if path == "/web/factory/projects" {
                if self.lane_3090_project.is_some() {
                    return Ok(Reply::Fail(409, "duplicate project name"));
                }
                let project = json!({"id": LANE_3090_PROJECT, "name": body["name"],
                    "defaultModelId": body["defaultModelId"], "modelScope": body["modelScope"]});
                self.lane_3090_project = Some(project.clone());
                return Ok(Reply::Body(json!({"project": project})));
            }
            if path == format!("{lane}/source-control-connections") {
                let connection = json!({"id": "lane-3090-connection",
                    "integrationId": body["integrationId"], "installationId": body["installationId"],
                    "repositories": []});
                self.lane_3090_connections.push(connection.clone());
                return Ok(Reply::Body(json!({"connection": connection})));
            }
            if path
                == format!("{lane}/source-control-connections/lane-3090-connection/repositories")
            {
                let repository = json!({"projectRepositoryId": "lane-3090-repository",
                    "repositoryId": body["repositoryId"], "setupCommand": body["setupCommand"]});
                self.lane_3090_repositories = json!([repository]);
                if let Some(connection) = self.lane_3090_connections.first_mut() {
                    connection["repositories"] = json!([{"repositoryId": body["repositoryId"]}]);
                }
                return Ok(Reply::Body(json!({})));
            }
            if path == format!("{work}/work-items") || path == format!("{lane}/work-items") {
                let lane_project = path.starts_with(&lane);
                let items = if lane_project {
                    &mut self.lane_3090
                } else {
                    &mut self.current
                };
                let Some(id) = bead_id(
                    body.pointer("/externalSource/externalId")
                        .and_then(Value::as_str),
                ) else {
                    return Ok(Reply::Fail(409, "missing or duplicate bead source"));
                };
                let card_id = format!("card-{id}");
                if items
                    .iter()
                    .any(|item| item["id"].as_str() == Some(card_id.as_str()))
                {
                    return Ok(Reply::Fail(409, "missing or duplicate bead source"));
                }
                if self.scenario == "create-failure" && !self.create_failed {
                    self.create_failed = true;
                    return Ok(Reply::Fail(503, "fixture card storage unavailable"));
                }
                let mut item = card(id, "intake", json!({"revision": 1}));
                if let Some(map) = item.as_object_mut() {
                    for key in ["title", "metadata"] {
                        match body.get(key) {
                            Some(value) => {
                                map.insert(key.to_owned(), value.clone());
                            }
                            None => {
                                map.shift_remove(key);
                            }
                        }
                    }
                }
                items.push(item.clone());
                return Ok(Reply::Body(json!({"workItem": item})));
            }
            if path.ends_with("/transition") {
                let lane_project = path.starts_with(&lane);
                let items = if lane_project {
                    &mut self.lane_3090
                } else {
                    &mut self.current
                };
                let project = if lane_project { &lane } else { &work };
                let Some(item) = items.iter_mut().find(|item| {
                    path == format!(
                        "{project}/work-items/{}/transition",
                        item["id"].as_str().unwrap_or_default()
                    )
                }) else {
                    return Ok(Reply::Fail(409, "incorrect transition"));
                };
                if body["stage"].as_str() != Some("planning")
                    || body["expectedRevision"] != item["revision"]
                {
                    return Ok(Reply::Fail(409, "incorrect transition"));
                }
                item["stages"] = json!([body["stage"]]);
                item["revision"] = json!(item["revision"].as_i64().unwrap_or_default() + 1);
                return Ok(Reply::Body(json!({"workItem": item.clone()})));
            }
            if path.ends_with("/decisions/decision-vb-refused/retry") {
                return Ok(Reply::Fail(422, "fixture cannot retry this decision"));
            }
            if path.ends_with("/decisions/decision-vb-transient/retry") {
                if !self.transient_retried {
                    self.transient_retried = true;
                    return Ok(Reply::Fail(429, "fixture rate limit"));
                }
                if let Some(decision) = self
                    .decisions
                    .iter_mut()
                    .chain(self.lane_3090_decisions.iter_mut())
                    .find(|decision| decision["id"] == "decision-vb-transient")
                {
                    decision["status"] = json!("retry");
                }
                return Ok(Reply::Body(json!({})));
            }
        }
        Ok(Reply::Fail(404, "unknown fixture API request"))
    }
}

struct Shared {
    factory: Factory,
    seen: HashSet<String>,
    audit: PathBuf,
}

impl Shared {
    fn process(
        &mut self,
        method: &str,
        url: &str,
        raw: Option<&[u8]>,
    ) -> Result<(u16, Value), String> {
        let body = match raw {
            Some(bytes) => {
                serde_json::from_slice::<Value>(bytes).map_err(|error| error.to_string())?
            }
            None => Value::Null,
        };
        let mut recorded = body.clone();
        if let Some(value) = body.get("requestId") {
            let id = value
                .as_str()
                .filter(|id| is_uuid_v4(id) && !self.seen.contains(*id))
                .ok_or("transition requestId must be a unique UUID v4")?
                .to_owned();
            self.seen.insert(id);
            recorded["requestId"] = json!("<unique UUID v4>");
        }
        let (status, reply) = match self.factory.handle(method, url, &body)? {
            Reply::Body(value) => (200, value),
            Reply::Fail(status, detail) => (status, json!({"error": detail})),
        };
        let mut operation = vec![json!("http"), json!(method), json!(url), json!(status)];
        if raw.is_some() {
            operation.push(recorded);
        }
        sink(&self.audit, &Value::Array(operation)).map_err(|error| error.to_string())?;
        Ok((status, reply))
    }
}

fn read_request(stream: &mut TcpStream) -> Result<(String, String, Option<Vec<u8>>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err("connection closed before headers".into());
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().split_whitespace();
    let method = parts.next().ok_or("missing method")?.to_owned();
    let url = parts.next().ok_or("missing url")?.to_owned();
    let length = lines
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>())
        })
        .transpose()?
        .unwrap_or(0);
    let body_start = head_end + 4;
    while buffer.len() < body_start + length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let end = (body_start + length).min(buffer.len());
    let body = (length > 0).then(|| buffer[body_start..end].to_vec());
    Ok((method, url, body))
}

fn respond(stream: &mut TcpStream, status: u16, body: Option<&Value>) {
    let text = body.map(Value::to_string).unwrap_or_default();
    let head = match body {
        Some(_) => format!(
            "HTTP/1.1 {status} Fixture\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            text.len()
        ),
        None => format!("HTTP/1.1 {status} Fixture\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
    };
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(text.as_bytes());
}

fn handle_connection(mut stream: TcpStream, shared: Arc<Mutex<Shared>>) {
    let outcome = read_request(&mut stream)
        .map_err(|error| error.to_string())
        .and_then(|(method, url, body)| {
            let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
            shared.process(&method, &url, body.as_deref())
        });
    match outcome {
        Ok((status, body)) => respond(&mut stream, status, Some(&body)),
        Err(error) => {
            eprintln!("fixture request failed: {error}");
            respond(&mut stream, 500, None);
        }
    }
}

fn start_server(factory: Factory, audit: PathBuf) -> Result<String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let shared = Arc::new(Mutex::new(Shared {
        factory,
        seen: HashSet::new(),
        audit,
    }));
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let shared = Arc::clone(&shared);
            thread::spawn(move || handle_connection(stream, shared));
        }
    });
    Ok(format!("http://127.0.0.1:{port}"))
}

fn sink(path: &Path, operation: &Value) -> Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{operation}")?;
    Ok(())
}

fn truthy_text(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty())
}

fn env_path(key: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(
        env::var_os(key).ok_or_else(|| format!("{key} is not set"))?,
    ))
}

/// Handle commands from the feeder's fixture `bd` executable.
fn fake_bd(scenario: &str, args: &[String]) -> Result<i32> {
    let tail: Vec<&str> = args.iter().map(String::as_str).collect();
    let (name, op, rest) = match tail.as_slice() {
        [name, op, rest @ ..] => (*name, *op, rest),
        _ => ("", "", &[][..]),
    };
    if scenario != "--actor" || name != ACTOR {
        return Err("unexpected bead actor".into());
    }
    let audit = env_path("FIXTURE_AUDIT")?;
    let beads_path = env_path("FIXTURE_BEADS")?;
    let mut values: Value = serde_json::from_str(&fs::read_to_string(&beads_path)?)?;
    let mut operation = vec![json!("bd"), json!(op)];
    operation.extend(rest.iter().map(|part| json!(part)));
    sink(&audit, &Value::Array(operation))?;

    let joined = rest.join(" ");
    let id = if op == "comments" {
        rest.get(1)
    } else {
        rest.first()
    };
    let mut exit = 0;
    let beads = values["beads"]
        .as_array_mut()
        .ok_or("fixture beads missing")?;
    let index = id.and_then(|id| {
        beads
            .iter()
            .position(|issue| issue["id"].as_str() == Some(*id))
    });
    if op == "ready" && joined == "-n 1000 --json" {
        let open: Vec<&Value> = beads
            .iter()
            .filter(|issue| issue["status"] == "open")
            .collect();
        println!("{}", serde_json::to_string(&open)?);
    } else if op == "dolt" && joined == "push" {
        let pushes = values["pushes"].as_u64().unwrap_or_default();
        if env::var("FIXTURE_SCENARIO").as_deref() == Ok("settle") && pushes == 0 {
            eprintln!("fixture Dolt push unavailable");
            exit = 1;
        }
        values["pushes"] = json!(pushes + 1);
    } else if let Some(index) = index {
        let issue = &mut beads[index];
        if op == "show" && rest.get(1) == Some(&"--json") {
            println!("{}", json!([issue.clone()]));
        } else if op == "update"
            && rest.get(1) == Some(&"--claim")
            && !truthy_text(issue.get("assignee"))
            && issue["status"] == "open"
        {
            issue["assignee"] = json!(ACTOR);
            issue["status"] = json!("in_progress");
        } else if op == "update"
            && rest.get(1) == Some(&"--status")
            && matches!(rest.get(2), Some(&"open") | Some(&"in_progress"))
        {
            issue["status"] = json!(rest[2]);
            if rest.get(3) == Some(&"--assignee") && rest.get(4) == Some(&"") {
                if let Some(map) = issue.as_object_mut() {
                    map.shift_remove("assignee");
                }
            }
        } else if op == "close" && rest.get(1) == Some(&"--reason") {
            issue["status"] = json!("closed");
        } else if op == "comments" && rest.first() == Some(&"add") && rest.len() == 3 {
            // The comment is recorded in the audit file; it does not change readiness.
        } else {
            return Err(format!("unexpected bead command: {}", json!([op, rest])).into());
        }
    } else {
        return Err(format!("unexpected bead command: {}", json!([op, rest])).into());
    }
    fs::write(&beads_path, values.to_string())?;
    Ok(exit)
}

fn guard() -> Result<()> {
    if env::var("SCARLETT_PARITY_FEEDER").as_deref() != Ok("yes") {
        return Err("Run inside the isolated feeder lab (SCARLETT_PARITY_FEEDER=yes).".into());
    }
    let interfaces = fs::read_to_string("/proc/net/dev")?;
    if interfaces
        .lines()
        .filter_map(|line| line.split_once(':').map(|(name, _)| name.trim()))
        .any(|name| name != "lo")
    {
        return Err("Run inside a network namespace with only loopback.".into());
    }
    Ok(())
}

fn absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(env::current_dir()?.join(path))
    }
}

fn write_script(path: &Path, body: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(path)?;
    file.write_all(body.as_bytes())?;
    Ok(())
}

struct Lab {
    home: PathBuf,
    cwd: PathBuf,
    entry: PathBuf,
    oracle: Option<PathBuf>,
    env: Vec<(String, String)>,
    audit: PathBuf,
    beads: PathBuf,
    state: PathBuf,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

impl Lab {
    fn create(entry: PathBuf, oracle: Option<PathBuf>, scenario: &str) -> Result<Self> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let home = env::temp_dir().join(format!("scarlett-feeder-{}-{nanos}", process::id()));
        fs::create_dir(&home)?;
        let bin = home.join("bin");
        let mut path = bin.display().to_string();
        if let Some(parent) = oracle.as_deref().and_then(Path::parent) {
            path.push(':');
            path.push_str(&parent.display().to_string());
        }
        path.push_str(":/usr/bin");
        let audit = home.join("audit.jsonl");
        let beads = home.join("beads.json");
        let vars = [
            ("PATH", path),
            ("HOME", home.display().to_string()),
            ("SCARLETT_PARITY_FEEDER", "yes".to_owned()),
            ("FIXTURE_DRIVER", env::current_exe()?.display().to_string()),
            ("FIXTURE_SCENARIO", scenario.to_owned()),
            ("FIXTURE_AUDIT", audit.display().to_string()),
            ("FIXTURE_BEADS", beads.display().to_string()),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        Ok(Self {
            cwd: home.join("src").join("velvet-ballistics"),
            state: home.join(".local/state/scarlett/velvet-feeder.json"),
            home,
            entry,
            oracle,
            env: vars,
            audit,
            beads,
        })
    }

    fn worker(&self, args: &[&str], describe_failure: bool) -> Result<i32> {
        let mut command = match &self.oracle {
            Some(node) => {
                let mut command = Command::new(node);
                command.arg(&self.entry);
                command
            }
            None => Command::new(&self.entry),
        };
        command
            .args(args)
            .current_dir(&self.cwd)
            .env_clear()
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::inherit())
            .stderr(Stdio::inherit());
        let code = if describe_failure {
            // Keep the error message but not V8's implementation-specific stack frames.
            let output = command.stdout(Stdio::piped()).output()?;
            let text = String::from_utf8_lossy(&output.stdout);
            let kept: Vec<&str> = text
                .split('\n')
                .filter(|line| {
                    let trimmed = line.trim_start();
                    !(trimmed.len() < line.len() && trimmed.starts_with("at "))
                })
                .collect();
            print!("{}", kept.join("\n"));
            output.status.code()
        } else {
            command.stdout(Stdio::inherit()).status()?.code()
        };
        code.ok_or_else(|| "feeder worker terminated by signal".into())
    }
}

fn run(lab: &mut Lab, scenario: &str, worker_args: &[&str]) -> Result<i32> {
    fs::create_dir_all(&lab.cwd)?;
    if scenario == "usage" {
        return lab.worker(worker_args, false);
    }
    let fixture = fixtures(scenario);
    let bin = lab.home.join("bin");
    fs::create_dir(&bin)?;
    write_script(
        &bin.join("bd"),
        "#!/bin/sh\nexec \"$FIXTURE_DRIVER\" bd \"$@\"\n",
    )?;
    fs::write(
        &lab.beads,
        json!({"beads": fixture.beads, "pushes": 0}).to_string(),
    )?;
    let factory = Factory::new(scenario, fixture);
    let url = start_server(factory, lab.audit.clone())?;
    lab.env.push(("FACTORY_URL".to_owned(), url));
    let describe_failure = scenario == "create-failure";
    for pass in [1, 2] {
        sink(&lab.audit, &json!(["pass", pass]))?;
        let status = lab.worker(&["feed", "--once"], describe_failure)?;
        if describe_failure {
            sink(&lab.audit, &json!(["exit", status]))?;
            let beads: Value = serde_json::from_str(&fs::read_to_string(&lab.beads)?)?;
            sink(&lab.audit, &json!(["beads-after-pass", beads]))?;
        } else if status != 0 {
            return Ok(status);
        }
    }
    println!("effects:\n{}", fs::read_to_string(&lab.audit)?.trim_end());
    println!("beads: {}", fs::read_to_string(&lab.beads)?.trim_end());
    println!("state:\n{}", fs::read_to_string(&lab.state)?.trim_end());
    Ok(0)
}

fn real_main() -> Result<i32> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let mut oracle = None;
    if args.first().map(String::as_str) == Some("--oracle") {
        if args.len() < 2 {
            eprintln!("{USAGE}");
            return Ok(2);
        }
        oracle = Some(PathBuf::from(&args[1]));
        args.drain(..2);
    }
    if args.is_empty() {
        eprintln!("{USAGE}");
        return Ok(2);
    }
    let entry = args.remove(0);
    let scenario = if args.is_empty() {
        "usage".to_owned()
    } else {
        args.remove(0)
    };
    guard()?;
    if entry == "bd" {
        return fake_bd(&scenario, &args);
    }
    let oracle = oracle.map(|node| absolute(&node)).transpose()?;
    let mut lab = Lab::create(absolute(Path::new(&entry))?, oracle, &scenario)?;
    let worker_args: Vec<&str> = args.iter().map(String::as_str).collect();
    run(&mut lab, &scenario, &worker_args)
}

fn main() {
    match real_main() {
        Ok(code) => process::exit(code),
        Err(error) => {
            eprintln!("feeder-worker-replay: {error}");
            process::exit(1);
        }
    }
}
