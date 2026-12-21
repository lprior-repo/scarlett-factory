use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

const PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const BEAD: &str = "vb-abc1";
const ACTOR: &str = "scarlett-factory";
const CARD: &str = "card-vb-abc1";
const JJ_SETUP: &str = r#"set -e; [ -d .jj ] || jj git init --colocate >/dev/null; test "$(jj root)" = "$(git rev-parse --show-toplevel)""#;

fn fleet_config(home: &Path) -> Value {
    json!({
        "active": true,
        "policy": {"globalCap": 4, "solLowAutoRatio": 99, "budgets": {"builds": 4, "gpuSlots": 4, "memoryBytes": 1, "diskBytes": 1}},
        "lanes": [{
            "key": "recovery-timeout",
            "projectId": PROJECT,
            "projectName": "velvet-ballistics",
            "projectPrefix": "velvet-ballistics",
            "modelPrefix": "local-5090/",
            "repoId": "fixture-repository",
            "ownerId": "fixture-owner",
            "owner": "Lewis",
            "actor": ACTOR,
            "workspaceRoot": home.join("workspace"),
            "checkout": home.join("checkout"),
            "stateFile": home.join("state/feeder.json"),
            "gpuSlots": 1,
            "maxActive": 1,
            "maxParked": 1,
            "pressure": {"lowDiskBytes": 1, "lowMemoryBytes": 1, "sampleIntervalSecs": 5, "maxAgeSecs": 15},
            "routes": [{"role": "implementer", "provider": "ai-deals", "model": "auto", "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1, "diskBytes": 1}}]
        }]
    })
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Clone)]
struct Request {
    method: String,
    path: String,
    body: Option<Value>,
}

struct ServerState {
    requests: Vec<Request>,
    cards: Vec<Value>,
    accepted_create: bool,
    post_accept_listings: usize,
}

struct FixtureServer {
    url: String,
    state: Arc<Mutex<ServerState>>,
}

impl FixtureServer {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}", listener.local_addr()?);
        let state = Arc::new(Mutex::new(ServerState {
            requests: Vec::new(),
            cards: Vec::new(),
            accepted_create: false,
            post_accept_listings: 0,
        }));
        let server_state = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server_state = Arc::clone(&server_state);
                thread::spawn(move || serve(stream, server_state));
            }
        });
        Ok(Self { url, state })
    }

    fn requests(&self) -> Result<Vec<Request>, Box<dyn std::error::Error>> {
        Ok(self.state.lock().map_err(|_| "fixture lock poisoned")?.requests.clone())
    }
}

fn serve(mut stream: TcpStream, state: Arc<Mutex<ServerState>>) {
    let Ok(request) = read_request(&mut stream) else { return };
    let Ok(mut state) = state.lock() else { return };
    state.requests.push(request.clone());
    let (status, response, drop_response) = handle_request(&request, &mut state);
    if drop_response {
        return;
    }
    let body = response.map(|value| value.to_string()).unwrap_or_default();
    let result = if body.is_empty() {
        format!("HTTP/1.1 {status} OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
    } else {
        format!(
            "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    let _ = stream.write_all(result.as_bytes());
}

fn read_request(stream: &mut TcpStream) -> Result<Request, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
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

fn handle_request(
    request: &Request,
    state: &mut ServerState,
) -> (u16, Option<Value>, bool) {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/web/config/models") => (
            200,
            Some(json!({"models": [{"id": "local-5090/qwen3.8-27b-uncensored"}]})),
            false,
        ),
        ("GET", "/web/factory/projects") => (
            200,
            Some(json!({"projects": [{
                "id": PROJECT,
                "name": "velvet-ballistics",
                "defaultModelId": "local-5090/qwen3.8-27b-uncensored",
                "modelScope": "factory"
            }]})),
            false,
        ),
        ("GET", path) if path.ends_with("/source-control-connections") => (
            200,
            Some(json!({"connections": [{
                "id": "fixture-connection",
                "integrationId": "fixture-integration",
                "installationId": "fixture-installation",
                "repositories": [{"repositoryId": "fixture-repository"}]
            }]})),
            false,
        ),
        ("GET", path) if path.ends_with("/environment") => (
            200,
            Some(json!({"environment": {"repositories": [{
                "projectRepositoryId": "fixture-repo",
                "repositoryId": "fixture-repository",
                "setupCommand": JJ_SETUP
            }]}})),
            false,
        ),
        ("GET", path) if path.ends_with("/boards/work") => (
            200,
            Some(json!({"board": {"name": "Work", "description": null, "revision": 1, "phases": []}})),
            false,
        ),
        ("GET", path) if path.ends_with("/intake-routes") => (
            200,
            Some(json!({"intakeRoutes": []})),
            false,
        ),
        ("GET", path) if path.contains("/decisions?") => (200, Some(json!({"decisions": []})), false),
        ("GET", path) if path.ends_with("/work-items") => {
            let cards = if state.accepted_create {
                state.post_accept_listings = state.post_accept_listings.saturating_add(1);
                if state.post_accept_listings <= 2 { Vec::new() } else { state.cards.clone() }
            } else {
                state.cards.clone()
            };
            (200, Some(json!({"workItems": cards})), false)
        }
        ("POST", path) if path.ends_with("/work-items") => {
            let title = request.body.as_ref().and_then(|body| body.get("title")).cloned().unwrap_or(Value::Null);
            state.cards.push(json!({
                "id": CARD,
                "title": title,
                "revision": 1,
                "stages": ["intake"],
                "stageHistory": []
            }));
            state.accepted_create = true;
            (200, None, true)
        }
        ("POST", path) if path.ends_with(&format!("/work-items/{CARD}/transition")) => {
            let Some(card) = state.cards.iter_mut().find(|card| card["id"] == CARD) else {
                return (404, Some(json!({"error": "card not found"})), false);
            };
            let stage = request.body.as_ref().and_then(|body| body.get("stage")).cloned().unwrap_or(Value::Null);
            card["revision"] = json!(2);
            card["stages"] = json!([stage]);
            (200, Some(json!({})), false)
        }
        ("PATCH", _) => (200, Some(json!({})), false),
        _ => (404, Some(json!({"error": "not found"})), false),
    }
}

struct ScratchHome(PathBuf);

impl Drop for ScratchHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn setup() -> Result<ScratchHome, Box<dyn std::error::Error>> {
    let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let home = std::env::temp_dir().join(format!("velvet-feeder-recovery-timeout-{}-{unique}", std::process::id()));
    fs::create_dir_all(home.join("bin"))?;
    fs::create_dir_all(home.join("checkout"))?;
    fs::create_dir_all(home.join("workspace"))?;
    fs::write(home.join("fleet.json"), serde_json::to_vec(&fleet_config(&home))?)?;
    fs::create_dir_all(home.join("state"))?;
    fs::write(home.join("state/feeder.json"), json!({"admissions": {
        BEAD: {"beadId": BEAD, "projectId": PROJECT, "phase": "claimed"}
    }}).to_string())?;
    let log = home.join("bd.log");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> {}\nif [ \"$1\" = \"--actor\" ]; then shift 2; fi\ncase \"$1\" in\n  ready) echo '[{{\"id\":\"{BEAD}\",\"title\":\"Add widget\",\"description\":\"Do it\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"open\",\"assignee\":null,\"created_at\":\"2026-01-01T00:00:00Z\"}}]';;\n  show) echo '[{{\"id\":\"{BEAD}\",\"title\":\"Add widget\",\"description\":\"Do it\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"{ACTOR}\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]';;\nesac\nexit 0\n",
        log.display()
    );
    let bd = home.join("bin/bd");
    fs::write(&bd, script)?;
    fs::set_permissions(&bd, fs::Permissions::from_mode(0o755))?;
    Ok(ScratchHome(home))
}

fn run(home: &Path, server: &FixtureServer) -> Result<Output, std::io::Error> {
    Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .args(["feed", "--once"])
        .env_clear()
        .env("HOME", home)
        .env("PATH", format!("{}:/usr/bin:/bin", home.join("bin").display()))
        .env("FACTORY_URL", &server.url)
        .env("SCARLETT_FLEET_CONFIG", home.join("fleet.json"))
        .current_dir(home.join("checkout"))
        .output()
}

#[test]
fn recovers_accepted_create_after_response_timeout_without_duplicate_or_tracker_release() -> TestResult {
    let home = setup()?;
    let server = FixtureServer::new()?;

    let first_run = run(&home.0, &server)?;
    assert!(!first_run.status.success());
    let state_path = home.0.join("state/feeder.json");
    let state: Value = serde_json::from_slice(&fs::read(&state_path)?)?;
    assert_eq!(state["admissions"][BEAD]["phase"], "create_unknown");
    let initial_requests = server.requests()?;
    let creates: Vec<_> = initial_requests.iter().filter(|request| request.method == "POST" && request.path.ends_with("/work-items")).collect();
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0].body.as_ref().and_then(|body| body["externalSource"]["externalId"].as_str()), Some("beads:vb-abc1"));

    let rebooted = run(&home.0, &server)?;
    assert!(rebooted.status.success(), "{}", String::from_utf8_lossy(&rebooted.stderr));

    let requests = server.requests()?;
    assert_eq!(requests.iter().filter(|request| request.method == "POST" && request.path.ends_with("/work-items")).count(), 1);
    let transition = requests.iter().find(|request| request.method == "POST" && request.path.ends_with(&format!("/work-items/{CARD}/transition")));
    assert_eq!(transition.and_then(|request| request.body.as_ref()).and_then(|body| body["stage"].as_str()), Some("planning"));
    let state: Value = serde_json::from_slice(&fs::read(&state_path)?)?;
    assert!(state["admissions"].get(BEAD).is_none());
    let tracker_calls = fs::read_to_string(home.0.join("bd.log"))?;
    assert!(!tracker_calls.lines().any(|line| line.contains(&format!("update {BEAD} --status open"))));
    assert!(!tracker_calls.lines().any(|line| line.contains(&format!("update {BEAD} --status open --assignee"))));
    let server_state = server.state.lock().map_err(|_| "fixture lock poisoned")?;
    assert_eq!(server_state.cards.len(), 1);
    assert_eq!(server_state.cards[0]["stages"], json!(["planning"]));
    Ok(())
}
