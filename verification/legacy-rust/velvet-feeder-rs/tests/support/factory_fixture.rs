#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Option<Value>,
}

pub struct FixtureServer {
    port: u16,
    state: Arc<Mutex<ServerState>>,
}

struct ServerState {
    requests: Vec<Request>,
    models: Vec<Value>,
    projects: Vec<Value>,
    base_connections: Vec<Value>,
    board: Value,
    environment: Value,
    intake_routes: Value,
    work_items: Vec<Value>,
    decisions: Vec<Value>,
    retry_refusal: bool,
}

impl FixtureServer {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture port");
        let port = listener.local_addr().unwrap().port();
        eprintln!("fixture server listening on port {port}");
        let state = Arc::new(Mutex::new(ServerState {
            requests: Vec::new(),
            models: vec![
                json!({"id": "local-5090/qwen3.8-27b-uncensored"}),
                json!({"id": "local-3090/qwen3.8-27b-uncensored"}),
            ],
            projects: vec![json!({
                "id": "25f2524e-439f-4a78-b524-c13801228534",
                "name": "velvet-ballistics",
                "defaultModelId": null,
                "modelScope": "project"
            })],
            base_connections: vec![json!({
                "id": "base-connection",
                "integrationId": "fixture-integration",
                "installationId": "fixture-installation",
                "repositories": [{"repositoryId": "fixture-repository"}]
            })],
            board: json!({
                "name": "Work",
                "description": null,
                "revision": 3,
                "phases": [
                    {"key": "intake", "kind": "waiting"},
                    {"key": "planning", "kind": "working", "runner": {"instructions": "stale"}, "exitTool": {"id": "submit_plan"}},
                    {"key": "execute", "kind": "working", "runner": {"instructions": "stale", "goal": {"objective": "Build", "maxRuns": 2}}},
                    {"key": "review", "kind": "waiting"},
                    {"key": "pr-review", "kind": "working", "runner": {"instructions": "stale"}, "outcomes": [{"key": "rest", "label": "Old", "to": "intake"}]},
                    {"key": "done", "kind": "terminal"},
                    {"key": "canceled", "kind": "terminal"}
                ]
            }),
            environment: json!({"repositories": []}),
            intake_routes: json!([
                {"id": "pull-route", "name": "Pull requests go to Review", "enabled": false, "revision": 5,
                 "when": {"operator": "OR", "conditions": [{"field": "pullRequest.draft", "operator": "equals", "value": false}]}}
            ]),
            work_items: Vec::new(),
            decisions: Vec::new(),
            retry_refusal: false,
        }));
        let handle = {
            let state = state.clone();
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let state = state.clone();
                    thread::spawn(move || handle_connection(stream, state));
                }
            })
        };
        let _ = handle;
        Self { port, state }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn requests(&self) -> Vec<Request> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn set_primary_project_model(&self, model_id: &str, model_scope: &str) {
        let mut state = self.state.lock().unwrap();
        let project = &mut state.projects[0];
        project["defaultModelId"] = json!(model_id);
        project["modelScope"] = json!(model_scope);
    }

    pub fn add_work_item(&self, item: Value) {
        self.state.lock().unwrap().work_items.push(item);
    }

    pub fn set_decisions(&self, decisions: Vec<Value>) {
        self.state.lock().unwrap().decisions = decisions;
    }

    pub fn set_retry_refusal(&self, refusal: bool) {
        self.state.lock().unwrap().retry_refusal = refusal;
    }
}

fn handle_connection(stream: TcpStream, state: Arc<Mutex<ServerState>>) {
    let mut stream = stream;
    let request = match read_request(&mut stream) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("fixture read error: {e}");
            return;
        }
    };
    let mut state = state.lock().unwrap();
    state.requests.push(request.clone());
    let (status, body) = handle_request(&request, &mut state);
    let has_body = body.is_some();
    let text = body.map(|v| v.to_string()).unwrap_or_default();
    let head = if has_body {
        format!(
            "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            text.len()
        )
    } else {
        format!("HTTP/1.1 {status} OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
    };
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(text.as_bytes());
}

fn read_request(stream: &mut TcpStream) -> Result<Request, String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let read = stream.read(&mut chunk).map_err(|e| e.to_string())?;
        if read == 0 {
            return Err("connection closed".into());
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().split_whitespace();
    let method = parts.next().ok_or("missing method")?.to_owned();
    let url = parts.next().ok_or("missing url")?.to_owned();
    let content_length = lines
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                Some(value.trim().parse::<usize>().map_err(|e| e.to_string()))
            } else {
                None
            }
        })
        .transpose()?
        .unwrap_or(0);
    let body_start = head_end + 4;
    while buffer.len() < body_start + content_length {
        let read = stream.read(&mut chunk).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let end = (body_start + content_length).min(buffer.len());
    let body = if content_length > 0 {
        Some(serde_json::from_slice(&buffer[body_start..end]).map_err(|e| e.to_string())?)
    } else {
        None
    };
    Ok(Request {
        method,
        path: url,
        body,
    })
}

fn handle_request(request: &Request, state: &mut ServerState) -> (u16, Option<Value>) {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/web/config/models") => (200, Some(json!({"models": state.models}))),
        ("GET", "/web/factory/projects") => (200, Some(json!({"projects": state.projects}))),
        ("GET", path) if path.ends_with("/source-control-connections") => {
            (200, Some(json!({"connections": state.base_connections})))
        }
        ("GET", path) if path.ends_with("/environment") => {
            (200, Some(json!({"environment": state.environment})))
        }
        ("GET", path) if path.ends_with("/boards/work") => {
            (200, Some(json!({"board": state.board})))
        }
        ("GET", path) if path.ends_with("/intake-routes") => {
            (200, Some(json!({"intakeRoutes": state.intake_routes})))
        }
        ("GET", path) if path.ends_with("/work-items") => {
            let work_items = if path.contains("30903090-439f-4a78-b524-c13801228534") {
                Vec::new()
            } else {
                state.work_items.clone()
            };
            (200, Some(json!({"workItems": work_items})))
        }
        ("GET", path) if path.contains("/decisions?") => {
            let limit = path
                .split("&")
                .find(|p| p.starts_with("limit="))
                .and_then(|p| p.split("=").nth(1))
                .unwrap_or("50");
            let limit: usize = limit.parse().unwrap_or(50);
            let offset = if path.contains("before=cursor-2") {
                limit
            } else {
                0
            };
            let page: Vec<Value> = state
                .decisions
                .iter()
                .skip(offset)
                .take(limit)
                .cloned()
                .collect();
            let next = if offset + limit < state.decisions.len() {
                Some("cursor-2".into())
            } else {
                None::<String>
            };
            let mut response = json!({"decisions": page});
            if let Some(cursor) = next {
                response["nextCursor"] = json!(cursor);
            }
            (200, Some(response))
        }
        ("POST", "/web/factory/projects") => {
            let body = request.body.as_ref().unwrap();
            let name = body["name"].as_str().unwrap();
            let model_id = body["defaultModelId"].as_str().unwrap();
            let id = if name.contains("3090") {
                "30903090-439f-4a78-b524-c13801228534"
            } else {
                "new-project-id"
            };
            let project = json!({
                "id": id,
                "name": name,
                "defaultModelId": model_id,
                "modelScope": body["modelScope"]
            });
            state.projects.push(project.clone());
            (200, Some(json!({"project": project})))
        }
        ("POST", path) if path.ends_with("/work-items") => {
            let body = request.body.as_ref().unwrap();
            let title = body["title"].as_str().unwrap();
            let external = body
                .get("externalSource")
                .and_then(|e| e.get("externalId"))
                .and_then(|e| e.as_str());
            let bead_id = external
                .and_then(|e| e.strip_prefix("beads:"))
                .and_then(|e| e.strip_prefix("vb-"))
                .map(|e| e.to_owned());
            if bead_id.is_none() {
                return (409, Some(json!({"error": "missing bead source"})));
            }
            let bead_id = bead_id.unwrap();
            let card_id = format!("card-vb-{bead_id}");
            let card = json!({
                "id": card_id,
                "title": title,
                "revision": 1,
                "stages": ["intake"],
                "stageHistory": []
            });
            state.work_items.push(card.clone());
            (200, Some(json!({"workItem": card})))
        }
        ("POST", path) if path.contains("/work-items/") && path.ends_with("/transition") => {
            let body = request.body.as_ref().unwrap();
            let card_id = path
                .rsplit("/work-items/")
                .next()
                .unwrap()
                .split("/")
                .next()
                .unwrap();
            let card = state
                .work_items
                .iter_mut()
                .find(|c| c["id"] == card_id)
                .unwrap();
            let stage = body["stage"].as_str().unwrap();
            let expected = body["expectedRevision"].as_u64().unwrap_or(0);
            if card["revision"] != expected {
                return (409, Some(json!({"error": "revision mismatch"})));
            }
            card["revision"] = json!(expected + 1);
            card["stages"] = json!([stage]);
            (200, Some(json!({})))
        }
        ("POST", path) if path.ends_with("/retry") => {
            if state.retry_refusal {
                (
                    400,
                    Some(json!({"error": "decision failed and cannot be retried"})),
                )
            } else {
                (200, Some(json!({})))
            }
        }
        ("PATCH", path)
            if path.starts_with("/web/factory/projects/") && path.matches('/').count() == 4 =>
        {
            (200, Some(json!({})))
        }
        ("PATCH", path) if path.ends_with("/boards/work") => {
            let body = request.body.as_ref().unwrap();
            merge_with_next_revision(&mut state.board, body);
            (200, Some(json!({})))
        }
        ("PATCH", path) if path.ends_with("/environment") => {
            let body = request.body.as_ref().unwrap();
            state.environment = body["repositories"].clone();
            (200, Some(json!({})))
        }
        ("PATCH", path) if path.contains("/intake-routes/") => {
            let body = request.body.as_ref().unwrap();
            let routes = state.intake_routes.as_array_mut().unwrap();
            let route_id = path.rsplit("/intake-routes/").next().unwrap();
            for route in routes {
                if route["id"] == route_id {
                    merge_with_next_revision(route, body);
                    break;
                }
            }
            (200, Some(json!({})))
        }
        ("PATCH", path) if path.ends_with("/work-items/") => (200, Some(json!({}))),
        ("POST", path)
            if path.contains("/source-control-connections/") && path.ends_with("/repositories") =>
        {
            let body = request.body.as_ref().unwrap();
            state.environment = json!({
                "repositories": [{
                    "projectRepositoryId": "fixture-repo",
                    "repositoryId": body["repositoryId"],
                    "setupCommand": body["setupCommand"]
                }]
            });
            (200, Some(json!({})))
        }
        ("POST", path) if path.ends_with("/source-control-connections") => {
            (200, Some(json!({"connection": {"id": "new-connection"}})))
        }
        _ => {
            eprintln!("fixture: unhandled {}/{}", request.method, request.path);
            (404, Some(json!({"error": "not found"})))
        }
    }
}

fn merge_with_next_revision(target: &mut Value, patch: &Value) {
    let revision = target["revision"].as_u64().unwrap_or(0);
    if let (Some(target), Some(patch)) = (target.as_object_mut(), patch.as_object()) {
        for (key, value) in patch {
            if key != "expectedRevision" {
                target.insert(key.clone(), value.clone());
            }
        }
        target.insert("revision".into(), serde_json::json!(revision + 1));
    }
}
