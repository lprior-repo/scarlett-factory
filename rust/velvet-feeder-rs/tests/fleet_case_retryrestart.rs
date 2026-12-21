use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT_A: &str = "25f2524e-439f-4a78-b524-c13801228531";
const PROJECT_B: &str = "25f2524e-439f-4a78-b524-c13801228532";
const ISSUE_B: &str = "vb-progress";
const ISSUE_A_STALE: &str = "vb-astale";
const ISSUE_A_REFUSED: &str = "vb-arefused";
const ISSUE_A_FRESH_PHASE: &str = "vb-afresh";
const ISSUE_B_STALE: &str = "vb-bstale";
const DECISION_A_STALE: &str = "decision-a-stale";
const DECISION_A_REFUSED: &str = "decision-a-refused";
const DECISION_A_PRE_PHASE: &str = "decision-a-pre-phase";
const DECISION_B_STALE: &str = "decision-b-stale";
const JJ_SETUP: &str = "set -e; [ -d .jj ] || jj git init --colocate >/dev/null; test \"$(jj root)\" = \"$(git rev-parse --show-toplevel)\"";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, std::io::Error> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).map_err(std::io::Error::other)?.as_nanos();
        let root = std::env::temp_dir().join(format!("velvet-retryrestart-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&root)?;
        Ok(Self(root))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
struct Request {
    method: String,
    path: String,
    body: Option<Value>,
}

struct ProjectData {
    work_items: Vec<Value>,
    decisions: Vec<Value>,
}

struct FixtureState {
    requests: Vec<Request>,
    state_root: PathBuf,
    projects: HashMap<String, ProjectData>,
    retry_counts: HashMap<String, usize>,
    retry_durable_at_request: HashMap<String, bool>,
}

struct FactoryFixture {
    url: String,
    state: Arc<Mutex<FixtureState>>,
}

impl FactoryFixture {
    fn new(root: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}", listener.local_addr()?);
        let state = Arc::new(Mutex::new(FixtureState {
            requests: Vec::new(),
            state_root: root.to_path_buf(),
            projects: HashMap::from([
                (PROJECT_A.to_owned(), ProjectData {
                    work_items: vec![active_card(ISSUE_A_STALE, "2026-12-01T01:00:00Z")?, active_card(ISSUE_A_REFUSED, "2026-12-01T01:00:00Z")?, active_card(ISSUE_A_FRESH_PHASE, "2026-12-01T02:00:00Z")?,],
                    decisions: vec![failed_decision(DECISION_A_STALE, &format!("card-{ISSUE_A_STALE}"), "2026-12-01T02:00:00Z"), failed_decision(DECISION_A_REFUSED, &format!("card-{ISSUE_A_REFUSED}"), "2026-12-01T02:00:00Z"), failed_decision(DECISION_A_PRE_PHASE, &format!("card-{ISSUE_A_FRESH_PHASE}"), "2026-12-01T01:00:00Z")],
                }),
                (PROJECT_B.to_owned(), ProjectData {
                    work_items: vec![active_card(ISSUE_B_STALE, "2026-12-01T01:00:00Z")?],
                    decisions: vec![failed_decision(DECISION_B_STALE, &format!("card-{ISSUE_B_STALE}"), "2026-12-01T02:00:00Z")],
                }),
            ]),
            retry_counts: HashMap::new(),
            retry_durable_at_request: HashMap::new(),
        }));
        let server_state = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = Arc::clone(&server_state);
                let _ = thread::Builder::new().spawn(move || serve(stream, shared));
            }
        });
        Ok(Self { url, state })
    }

    fn requests(&self) -> Result<Vec<Request>, Box<dyn std::error::Error>> {
        self.state.lock().map(|state| state.requests.clone()).map_err(|_| "fixture lock poisoned".into())
    }

    fn card_count(&self, project: &str) -> Result<usize, Box<dyn std::error::Error>> {
        self.state.lock().map(|state| state.projects.get(project).map_or(0, |data| data.work_items.len())).map_err(|_| "fixture lock poisoned".into())
    }

    fn card_stage(&self, project: &str, card: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        self.state.lock()
            .map(|state| state.projects.get(project)
                .and_then(|data| data.work_items.iter().find(|item| item["id"] == card))
                .and_then(|item| item["stages"].as_array())
                .and_then(|stages| stages.first())
                .and_then(Value::as_str)
                .map(str::to_owned))
            .map_err(|_| "fixture lock poisoned".into())
    }

    fn retry_count(&self, id: &str) -> Result<usize, Box<dyn std::error::Error>> {
        self.state.lock().map(|state| state.retry_counts.get(id).copied().unwrap_or(0)).map_err(|_| "fixture lock poisoned".into())
    }

    fn retry_was_durable(&self, id: &str) -> Result<bool, Box<dyn std::error::Error>> {
        self.state.lock().map(|state| state.retry_durable_at_request.get(id).copied().unwrap_or(false)).map_err(|_| "fixture lock poisoned".into())
    }
}

fn active_card(id: &str, entered_at: &str) -> Result<Value, serde_json::Error> {
    Ok(json!({
        "id": format!("card-{id}"),
        "title": format!("[{id}] existing active work"),
        "revision": 1,
            "stages": ["execute"],
            "stageHistory": [{"stage": "execute", "enteredAt": entered_at}]
    }))
}

fn failed_decision(id: &str, card_id: &str, created_at: &str) -> Value {
    json!({
        "id": id,
        "workItemId": card_id,
        "status": "failed",
        "role": "execute",
        "canRetry": true,
        "failureCode": "build_error",
        "lastError": "fixture failure",
        "createdAt": created_at
    })
}

fn serve(mut stream: TcpStream, shared: Arc<Mutex<FixtureState>>) {
    let Ok(request) = read_request(&mut stream) else { return };
    let Ok(mut state) = shared.lock() else { return };
    state.requests.push(request.clone());
    let (status, body, drop_response) = response(&request, &mut state);
    if drop_response {
        return;
    }
    let text = body.map(|value| value.to_string()).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        text.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(text.as_bytes());
}

fn read_request(stream: &mut TcpStream) -> Result<Request, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    let head_end = loop {
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
        let count = stream.read(&mut chunk)?;
        if count == 0 {
            return Err("connection closed before request headers".into());
        }
        bytes.extend_from_slice(&chunk[..count]);
    };
    let head = String::from_utf8(bytes[..head_end].to_vec())?;
    let mut lines = head.split("\r\n");
    let mut start = lines.next().ok_or("missing request line")?.split_whitespace();
    let method = start.next().ok_or("missing method")?.to_owned();
    let path = start.next().ok_or("missing path")?.to_owned();
    let content_length = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map(|(_, value)| value.trim().parse::<usize>())
        .transpose()?
        .unwrap_or(0);
    let body_start = head_end + 4;
    while bytes.len() < body_start + content_length {
        let count = stream.read(&mut chunk)?;
        if count == 0 {
            return Err("connection closed before request body".into());
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    let body = (content_length > 0)
        .then(|| serde_json::from_slice(&bytes[body_start..body_start + content_length]))
        .transpose()?;
    Ok(Request { method, path, body })
}

fn response(request: &Request, state: &mut FixtureState) -> (u16, Option<Value>, bool) {
    let project_id = [PROJECT_A, PROJECT_B].into_iter().find(|id| request.path.contains(id));
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/web/config/models") => (200, Some(json!({"models": [{"id": "ai-deals/auto"}]})), false),
        ("GET", "/web/factory/projects") => (200, Some(json!({"projects": [
            {"id": PROJECT_A, "name": "retry-alpha", "defaultModelId": "ai-deals/auto", "modelScope": "factory"},
            {"id": PROJECT_B, "name": "retry-beta", "defaultModelId": "ai-deals/auto", "modelScope": "factory"}
        ]})), false),
        ("GET", path) if path.ends_with("/source-control-connections") => (200, Some(json!({"connections": [{
            "id": "fixture-connection", "integrationId": "fixture-integration", "installationId": "fixture-installation",
            "repositories": [{"repositoryId": "fixture-repository"}]
        }]})), false),
        ("GET", path) if path.ends_with("/environment") => (200, Some(json!({"environment": {"repositories": [{
            "repositoryId": "fixture-repository", "projectRepositoryId": "fixture-project-repository", "setupCommand": JJ_SETUP
        }]}})), false),
        ("GET", path) if path.ends_with("/boards/work") => (200, Some(json!({"board": {"name": "Work", "description": null, "revision": 1, "phases": []}})), false),
        ("GET", path) if path.ends_with("/intake-routes") => (200, Some(json!({"intakeRoutes": []})), false),
        ("GET", path) if path.ends_with("/work-items") => {
            let Some(id) = project_id else { return (404, Some(json!({"error": "unknown project"})), false) };
            let Some(project) = state.projects.get(id) else { return (404, Some(json!({"error": "unknown project"})), false) };
            (200, Some(json!({"workItems": project.work_items})), false)
        }
        ("GET", path) if path.contains("/decisions?") => {
            let Some(id) = project_id else { return (404, Some(json!({"error": "unknown project"})), false) };
            let Some(project) = state.projects.get(id) else { return (404, Some(json!({"error": "unknown project"})), false) };
            (200, Some(json!({"decisions": project.decisions})), false)
        }
        ("POST", path) if path.ends_with("/retry") => {
            let decision = path.rsplit('/').nth(1).unwrap_or_default().to_owned();
            let state_side = if decision.starts_with("decision-a-") { "alpha" } else { "beta" };
            let state_path = state.state_root.join(format!("state-{state_side}/feeder.json"));
            let durable = fs::read(state_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|persisted| persisted["retried"].get(&decision).is_some());
            state.retry_durable_at_request.insert(decision.clone(), durable);
            let count = state.retry_counts.entry(decision.clone()).or_default();
            *count = count.saturating_add(1);
            let refused = decision == DECISION_A_REFUSED && *count == 1;
            let drop_response = decision == DECISION_A_STALE && *count == 1;
            if !refused {
                for project in state.projects.values_mut() {
                    if let Some(entry) = project.decisions.iter_mut().find(|entry| entry["id"] == decision) {
                        entry["status"] = json!("running");
                    }
                }
            }
            if refused {
                (400, Some(json!({"error": "decision cannot be retried"})), false)
            } else {
                (200, None, drop_response)
            }
        }
        ("POST", path) if path.ends_with("/work-items") => {
            let Some(id) = project_id else { return (404, Some(json!({"error": "unknown project"})), false) };
            let Some(project) = state.projects.get_mut(id) else { return (404, Some(json!({"error": "unknown project"})), false) };
            let title = request.body.as_ref().and_then(|body| body["title"].as_str()).unwrap_or("[vb-progress] independent progress");
            let issue = title.split_once('[').and_then(|(_, rest)| rest.split_once(']')).map(|(tag, _)| tag).unwrap_or(ISSUE_B);
            if project.work_items.iter().any(|existing| existing["title"] == title) {
                return (200, Some(json!({"workItem": {"id": format!("card-{issue}"), "revision": 1}})), false);
            }
            let card = json!({"id": format!("card-{issue}"), "title": title, "revision": 1, "stages": ["intake"], "stageHistory": []});
            project.work_items.push(card.clone());
            (200, Some(json!({"workItem": {"id": card["id"], "revision": 1}})), false)
        }
        ("POST", path) if path.contains("/work-items/") && path.ends_with("/transition") => {
            let Some(id) = project_id else { return (404, Some(json!({"error": "unknown project"})), false) };
            let card_id = path.split("/work-items/").nth(1).and_then(|tail| tail.split('/').next()).unwrap_or_default();
            let cross_profile = id == PROJECT_A && state.projects.get(id).is_some_and(|project| {
                project.work_items.iter().any(|item| {
                    item["id"] == card_id && item["title"].as_str().is_some_and(|title| title.starts_with(&format!("[{ISSUE_B}]")))
                })
            });
            if cross_profile {
                return (404, Some(json!({"error": "cross-profile card transition"})), false);
            }
            let Some(project) = state.projects.get_mut(id) else { return (404, Some(json!({"error": "unknown project"})), false) };
            let Some(card) = project.work_items.iter_mut().find(|card| card["id"] == card_id) else { return (404, Some(json!({"error": "unknown card"})), false) };
            let stage = request.body.as_ref().and_then(|body| body["stage"].as_str()).unwrap_or_default();
            card["revision"] = json!(card["revision"].as_u64().unwrap_or(0).saturating_add(1));
            card["stages"] = json!([stage]);
            (200, Some(json!({})), false)
        }
        ("POST", path) if path.contains("/source-control-connections/") && path.ends_with("/repositories") => (200, Some(json!({})), false),
        ("PATCH", _) => (200, Some(json!({})), false),
        _ => (404, Some(json!({"error": "not found"})), false),
    }
}

fn lane_config(key: &str, project_id: &str, project_name: &str, side: &str, root: &Path) -> Value {
    json!({
        "key": key,
        "projectId": project_id,
        "projectName": project_name,
        "projectPrefix": format!("retry-{side}"),
        "modelPrefix": "ai-deals/",
        "repoId": "fixture-repository",
        "ownerId": format!("owner-{side}"),
        "owner": format!("owner-{side}"),
        "actor": format!("actor-{side}"),
        "workspaceRoot": root.join(format!("workspace-{side}")),
        "checkout": root.join(format!("checkout-{side}")),
        "stateFile": root.join(format!("state-{side}/feeder.json")),
        "gpuSlots": 3,
        "maxActive": 4,
        "maxParked": 4,
        "pressure": {"lowDiskBytes": 1, "lowMemoryBytes": 1, "sampleIntervalSecs": 5, "maxAgeSecs": 15},
        "routes": [{"role": "implementer", "provider": "ai-deals", "model": "auto", "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1, "diskBytes": 1}}]
    })
}

fn prepare(root: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    for side in ["alpha", "beta"] {
        fs::create_dir_all(root.join(format!("checkout-{side}")))?;
        fs::create_dir_all(root.join(format!("workspace-{side}")))?;
    }
    let bead = json!({
        "id": ISSUE_B,
        "title": "Independent lane progress",
        "description": "Progress in a different profile must continue",
        "priority": 1,
        "issue_type": "task",
        "status": "open",
        "assignee": null,
        "created_at": "2026-01-01T00:00:00Z"
    });
    let ready = serde_json::to_string(&json!([bead.clone()]))?;
    let claimed = serde_json::to_string(&json!([{
        "id": ISSUE_B,
        "title": bead["title"],
        "description": bead["description"],
        "priority": 1,
        "issue_type": "task",
        "status": "in_progress",
        "assignee": "actor-beta",
        "created_at": "2026-01-01T00:00:00Z"
    }]))?;
    let script = format!(
        "#!/bin/sh\nprintf '%s|%s\\n' \"$PWD\" \"$*\" >> '{}'\nif [ \"$1\" = \"--actor\" ]; then shift 2; fi\ncase \"$1\" in\n  ready) case \"$PWD\" in *checkout-beta) printf '%s\\n' '{}' ;; *) printf '%s\\n' '[]' ;; esac;;\n  show) printf '%s\\n' '{}' ;;\nesac\nexit 0\n",
        root.join("bd.log").display(), ready.replace('\'', "'\\''"), claimed.replace('\'', "'\\''")
    );
    let bin = root.join("bin");
    fs::create_dir_all(&bin)?;
    let bd = bin.join("bd");
    fs::write(&bd, script)?;
    fs::set_permissions(&bd, fs::Permissions::from_mode(0o755))?;
    let config_path = root.join("fleet.json");
    let config = json!({
        "active": true,
        "policy": {"globalCap": 4, "solLowAutoRatio": 99, "budgets": {"builds": 4, "gpuSlots": 4, "memoryBytes": 4, "diskBytes": 4}},
        "lanes": [
            lane_config("alpha", PROJECT_A, "retry-alpha", "alpha", root),
            lane_config("beta", PROJECT_B, "retry-beta", "beta", root)
        ]
    });
    fs::write(&config_path, serde_json::to_vec(&config)?)?;
    Ok(config_path)
}

fn feed_once(root: &Path, config: &Path, factory: &FactoryFixture) -> Result<Output, std::io::Error> {
    Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .args(["feed", "--once"])
        .env_clear()
        .env("HOME", root)
        .env("PATH", format!("{}:/usr/bin:/bin", root.join("bin").display()))
        .env("FACTORY_URL", &factory.url)
        .env("SCARLETT_FLEET_CONFIG", config)
        .current_dir(root)
        .output()
}

fn count_requests(requests: &[Request], project: &str, suffix: &str, method: &str) -> usize {
    requests.iter().filter(|request| request.method == method && request.path.contains(project) && request.path.ends_with(suffix)).count()
}

#[test]
fn durable_retry_restarts_bound_attempts_while_fresh_phase_and_other_profile_progress() -> TestResult {
    let scratch = Scratch::new()?;
    let root = scratch.path();
    let config = prepare(root)?;
    let factory = FactoryFixture::new(root)?;

    let first = feed_once(root, &config, &factory)?;
    assert_eq!(first.status.code(), Some(0), "first pass failed; stdout: {}; stderr: {}", String::from_utf8_lossy(&first.stdout), String::from_utf8_lossy(&first.stderr));
    assert_eq!(factory.retry_count(DECISION_A_STALE)?, 1, "first profile must attempt the stale decision once");
    assert_eq!(factory.retry_count(DECISION_A_REFUSED)?, 1, "profile A must also exercise an explicit refusal");
    assert_eq!(factory.retry_count(DECISION_A_PRE_PHASE)?, 0, "a decision from before the current phase must not be retried");
    assert_eq!(factory.retry_count(DECISION_B_STALE)?, 1, "profile B must attempt its own stale decision once");
    assert!(factory.retry_was_durable(DECISION_A_STALE)?, "retry intent must be durable before Factory receives the request");
    assert!(factory.retry_was_durable(DECISION_B_STALE)?, "each profile's retry intent must be durable before Factory receives the request");

    let state_a_path = root.join("state-alpha/feeder.json");
    let state_b_path = root.join("state-beta/feeder.json");
    let state_a: Value = serde_json::from_slice(&fs::read(&state_a_path)?)?;
    let state_b: Value = serde_json::from_slice(&fs::read(&state_b_path)?)?;
    assert_eq!(state_a["retried"][DECISION_A_STALE], "pending", "lost retry acknowledgement must remain durably pending rather than replayable");
    assert_eq!(state_a["retried"][DECISION_A_REFUSED], "refused", "explicitly refused retry outcome must remain durably recorded");
    assert!(state_a["retried"].get(DECISION_A_PRE_PHASE).is_none(), "fresh phase must not acquire a retry record");
    assert_eq!(state_b["retried"][DECISION_B_STALE], "accepted", "accepted retry outcome must be recorded without parking it");
    assert!(state_a["retried"].get(DECISION_B_STALE).is_none(), "profile B retry record must not leak into profile A");
    assert!(state_b["retried"].get(DECISION_A_STALE).is_none(), "profile A retry record must not leak into profile B");
    let initial_requests = factory.requests()?;
    assert_eq!(count_requests(&initial_requests, PROJECT_B, "/work-items", "POST"), 1, "profile B should dispatch independent ready work in the same pass");
    assert_eq!(factory.card_count(PROJECT_A)?, 3, "profile B progress must not be dispatched into profile A's project");
    assert_eq!(factory.card_count(PROJECT_B)?, 2, "profile B must retain its original stale work plus the independently dispatched card");
    assert_eq!(factory.card_stage(PROJECT_B, &format!("card-{ISSUE_B}"))?.as_deref(), Some("planning"), "independent card must advance to planning in its own lane");

    let restarted = feed_once(root, &config, &factory)?;
    assert_eq!(restarted.status.code(), Some(0), "restart failed: {}", String::from_utf8_lossy(&restarted.stderr));
    assert_eq!(factory.retry_count(DECISION_A_STALE)?, 1, "ambiguous retry must not be replayed after restart");
    assert_eq!(factory.retry_count(DECISION_B_STALE)?, 1, "successful retry must not be replayed after restart");
    assert_eq!(factory.retry_count(DECISION_A_PRE_PHASE)?, 0, "fresh phase remains ineligible after restart");
    let state_a: Value = serde_json::from_slice(&fs::read(&state_a_path)?)?;
    let state_b: Value = serde_json::from_slice(&fs::read(&state_b_path)?)?;
    assert_eq!(state_a["retried"][DECISION_A_STALE], "pending", "ambiguous retry state must survive restart");
    assert_eq!(state_a["retried"][DECISION_A_REFUSED], "refused", "explicit refusal state must survive restart");
    assert_eq!(state_b["retried"][DECISION_B_STALE], "accepted", "accepted retry state must survive restart");

    let restarted_again = feed_once(root, &config, &factory)?;
    assert_eq!(restarted_again.status.code(), Some(0), "subsequent pass failed: {}", String::from_utf8_lossy(&restarted_again.stderr));
    let requests = factory.requests()?;
    assert_eq!(factory.retry_count(DECISION_A_STALE)?, 1, "retry attempts must remain bounded across repeated process restarts");
    assert_eq!(factory.retry_count(DECISION_A_REFUSED)?, 1, "refused attempts must remain bounded across repeated process restarts");
    assert_eq!(factory.retry_count(DECISION_B_STALE)?, 1, "retry attempts must remain bounded across repeated process restarts");
    assert_eq!(factory.retry_count(DECISION_A_PRE_PHASE)?, 0);
    let state_a: Value = serde_json::from_slice(&fs::read(&state_a_path)?)?;
    let state_b: Value = serde_json::from_slice(&fs::read(&state_b_path)?)?;
    assert_eq!(state_a["retried"][DECISION_A_STALE], "pending", "ambiguous outcome remains persisted across repeated restarts");
    assert_eq!(state_a["retried"][DECISION_A_REFUSED], "refused", "explicit refusal remains persisted across repeated restarts");
    assert_eq!(state_b["retried"][DECISION_B_STALE], "accepted", "accepted outcome remains persisted across repeated restarts");
    assert_eq!(count_requests(&requests, PROJECT_A, &format!("/decisions/{DECISION_A_STALE}/retry"), "POST"), 1);
    assert_eq!(count_requests(&requests, PROJECT_A, &format!("/decisions/{DECISION_A_REFUSED}/retry"), "POST"), 1);
    assert_eq!(count_requests(&requests, PROJECT_A, &format!("/decisions/{DECISION_A_PRE_PHASE}/retry"), "POST"), 0);
    assert_eq!(count_requests(&requests, PROJECT_B, &format!("/decisions/{DECISION_B_STALE}/retry"), "POST"), 1);
    assert_eq!(count_requests(&requests, PROJECT_B, "/work-items", "POST"), 1, "other profile's work should be created exactly once");
    assert_eq!(count_requests(&requests, PROJECT_B, &format!("/work-items/card-{ISSUE_B}/transition"), "POST"), 1, "independent work must advance through profile B's project");
    assert_eq!(factory.card_count(PROJECT_A)?, 3, "restarts must not place profile B's new card in profile A");
    assert_eq!(factory.card_count(PROJECT_B)?, 2, "restarts must not duplicate profile B's card");
    assert_eq!(factory.card_stage(PROJECT_B, &format!("card-{ISSUE_B}"))?.as_deref(), Some("planning"), "restarts must retain the independent card's lane-specific dispatch");

    let log = fs::read_to_string(root.join("bd.log"))?;
    assert!(!log.lines().any(|line| line.contains(&format!("comments add {ISSUE_B_STALE}"))), "an accepted retry remains acknowledged without a parking comment across restarts, even while its original failure is listed");
    assert!(!log.lines().any(|line| line.contains(&format!("comments add {ISSUE_A_STALE}"))), "ambiguous retry response must not trigger an incorrect parking comment");
    let parked = log.lines().filter(|line| line.contains(&format!("comments add {ISSUE_A_REFUSED}"))).collect::<Vec<_>>();
    assert_eq!(parked.len(), 1, "explicitly refused retry parking report should be bounded to one comment");
    assert!(parked[0].contains("checkout-alpha") && parked[0].contains(DECISION_A_REFUSED) && parked[0].contains("build_error"), "refused retry must be parked with stable decision identity and failure reason");
    assert!(!log.lines().any(|line| line.contains(&format!("comments add {ISSUE_A_FRESH_PHASE}"))), "pre-phase failure must not be reported as an eligible retry");
    Ok(())
}
