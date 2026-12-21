use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const FAILED_PROJECT: &str = "project-configured-but-missing";
const WRONG_PROJECT: &str = "same-name-wrong-project";
const HEALTHY_PROJECT: &str = "healthy-project";
const JJ_SETUP: &str = "set -e; [ -d .jj ] || jj git init --colocate >/dev/null; test \"$(jj root)\" = \"$(git rev-parse --show-toplevel)\"";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> TestResult<Self> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = std::env::temp_dir().join(format!("velvet-feeder-lane-fault-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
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
struct RecordedRequest {
    method: String,
    path: String,
    body: Option<Value>,
}

struct Factory {
    url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl Factory {
    fn new() -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}", listener.local_addr()?);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let server_requests = Arc::clone(&requests);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let requests = Arc::clone(&server_requests);
                let _ = thread::Builder::new().spawn(move || {
                    let _ = serve(stream, requests);
                });
            }
        });
        Ok(Self { url, requests })
    }

    fn requests(&self) -> TestResult<Vec<RecordedRequest>> {
        self.requests
            .lock()
            .map(|requests| requests.clone())
            .map_err(|_| std::io::Error::other("Factory fixture request log was poisoned").into())
    }
}

fn serve(mut stream: TcpStream, requests: Arc<Mutex<Vec<RecordedRequest>>>) -> TestResult {
    let request = read_request(&mut stream)?;
    requests
        .lock()
        .map_err(|_| std::io::Error::other("Factory fixture request log was poisoned"))?
        .push(request.clone());
    let body = response(&request).to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        body
    )?;
    Ok(())
}

fn read_request(stream: &mut TcpStream) -> TestResult<RecordedRequest> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    let head_end = loop {
        if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break index;
        }
        let count = stream.read(&mut chunk)?;
        if count == 0 {
            return Err(std::io::Error::other("Factory fixture received an incomplete request").into());
        }
        bytes.extend_from_slice(&chunk[..count]);
    };
    let head = String::from_utf8(bytes[..head_end].to_vec())?;
    let mut lines = head.split("\r\n");
    let first_line = lines.next().ok_or("request has no request line")?;
    let mut first = first_line.split_whitespace();
    let method = first.next().ok_or("request has no method")?.to_owned();
    let path = first.next().ok_or("request has no path")?.to_owned();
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
            return Err(std::io::Error::other("Factory fixture received a truncated request body").into());
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    let body = (content_length > 0)
        .then(|| serde_json::from_slice(&bytes[body_start..body_start + content_length]))
        .transpose()?;
    Ok(RecordedRequest { method, path, body })
}

fn response(request: &RecordedRequest) -> Value {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/web/config/models") => json!({"models": [{"id": "ai-deals/auto"}]}),
        ("GET", "/web/factory/projects") => json!({"projects": [
            {"id": WRONG_PROJECT, "name": "fault-lane"},
            {"id": HEALTHY_PROJECT, "name": "healthy-lane"}
        ]}),
        ("GET", path) if path.ends_with("/source-control-connections") => {
            let repository_id = if path.contains(HEALTHY_PROJECT) { "repo-healthy" } else { "repo-bad" };
            json!({"connections": [{
                "id": "connection", "integrationId": "fixture-integration",
                "installationId": "fixture-installation", "repositories": [{"repositoryId": repository_id}]
            }]})
        }
        ("GET", path) if path.ends_with("/environment") => {
            let repository_id = if path.contains(HEALTHY_PROJECT) { "repo-healthy" } else { "repo-bad" };
            json!({"environment": {"repositories": [{
                "projectRepositoryId": "project-repo", "repositoryId": repository_id, "setupCommand": JJ_SETUP
            }]}})
        },
        ("POST", path) if path.ends_with("/source-control-connections") => json!({"connection": {"id": "new-connection"}}),
        ("POST", path) if path.contains("/source-control-connections/") && path.ends_with("/repositories") => json!({}),
        ("GET", path) if path.ends_with("/boards/work") => json!({"board": {
            "name": "Work", "description": null, "revision": 1, "phases": []
        }}),
        ("GET", path) if path.ends_with("/intake-routes") => json!({"intakeRoutes": []}),
        ("GET", path) if path.ends_with("/work-items") => json!({"workItems": []}),
        ("GET", path) if path.contains("/decisions?") => json!({"decisions": []}),
        ("POST", path) if path.ends_with("/work-items") => {
            let external_id = request.body.as_ref()
                .and_then(|body| body.get("externalSource"))
                .and_then(|source| source.get("externalId"))
                .and_then(Value::as_str)
                .unwrap_or("beads:unknown");
            let card_id = external_id.replace(':', "-");
            json!({"workItem": {
                "id": format!("card-{card_id}"), "title": format!("[{external_id}] fixture"),
                "revision": 1, "stages": ["intake"], "stageHistory": []
            }})
        }
        _ => json!({}),
    }
}

fn lane(key: &str, project_id: &str, project_name: &str, side: &str, root: &Path) -> Value {
    json!({
        "key": key,
        "projectId": project_id,
        "projectName": project_name,
        "projectPrefix": format!("{side}-"),
        "modelPrefix": "ai-deals/",
        "repoId": format!("repo-{side}"),
        "ownerId": format!("owner-{side}"),
        "owner": format!("owner-{side}"),
        "actor": format!("actor-{side}"),
        "workspaceRoot": root.join(format!("workspace-{side}")),
        "checkout": root.join(format!("checkout-{side}")),
        "stateFile": root.join(format!("state-{side}/feeder.json")),
        "gpuSlots": 1,
        "maxActive": 1,
        "maxParked": 1,
        "pressure": {
            "lowDiskBytes": 1, "lowMemoryBytes": 1,
            "sampleIntervalSecs": 5, "maxAgeSecs": 15
        },
        "routes": [{
            "role": "implementer", "provider": "ai-deals", "model": "auto",
            "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1, "diskBytes": 1}
        }]
    })
}

fn prepare(root: &Path) -> TestResult<PathBuf> {
    fs::create_dir_all(root.join("bin"))?;
    for side in ["bad", "healthy"] {
        fs::create_dir_all(root.join(format!("checkout-{side}")))?;
        fs::create_dir_all(root.join(format!("workspace-{side}")))?;
        fs::create_dir_all(root.join(format!("state-{side}")))?;
        fs::write(root.join(format!("state-{side}/feeder.json")), "{}")?;
    }
    let log = root.join("bd.log");
    let stub = format!(
        "#!/bin/sh\necho \"$PWD|$*\" >> '{}'\nif [ \"$1\" = \"--actor\" ]; then shift 2; fi\ncase \"$1\" in\n  ready) case \"$PWD\" in *checkout-bad) echo '[{{\"id\":\"vb-bad\",\"title\":\"bad task\",\"description\":\"\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"open\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]';; *) echo '[{{\"id\":\"vb-healthy\",\"title\":\"[vb-healthy] healthy task\",\"description\":\"lane-specific work\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"open\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]';; esac;;\n  show) case \"$PWD\" in *checkout-bad) echo '[{{\"id\":\"vb-bad\",\"title\":\"bad task\",\"description\":\"\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"actor-bad\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]';; *) echo '[{{\"id\":\"vb-healthy\",\"title\":\"[vb-healthy] healthy task\",\"description\":\"lane-specific work\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"actor-healthy\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]';; esac;;\nesac\nexit 0\n",
        log.display()
    );
    let path = root.join("bin/bd");
    fs::write(&path, stub)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    let config = json!({
        "active": true,
        "policy": {
            "globalCap": 2,
            "solLowAutoRatio": 99,
            "budgets": {"builds": 2, "gpuSlots": 2, "memoryBytes": 2, "diskBytes": 2}
        },
        "lanes": [
            lane("bad", FAILED_PROJECT, "fault-lane", "bad", root),
            lane("healthy", HEALTHY_PROJECT, "healthy-lane", "healthy", root)
        ]
    });
    let config_path = root.join("fleet.json");
    fs::write(&config_path, serde_json::to_vec(&config)?)?;
    Ok(config_path)
}

#[test]
fn missing_exact_project_does_not_claim_there_and_healthy_lane_still_dispatches() -> TestResult {
    let scratch = Scratch::new()?;
    let root = scratch.path();
    let config_path = prepare(root)?;
    let factory = Factory::new()?;
    let output = Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .args(["feed", "--once"])
        .env_clear()
        .env("HOME", root)
        .env("PATH", format!("{}:/usr/bin:/bin", root.join("bin").display()))
        .env("FACTORY_URL", &factory.url)
        .env("SCARLETT_FLEET_CONFIG", &config_path)
        .current_dir(root)
        .output()?;

    assert_eq!(output.status.code(), Some(1), "a failed profile must remain visible in --once status");
    let bd_log = fs::read_to_string(root.join("bd.log"))?;
    assert!(bd_log.contains("checkout-healthy|--actor actor-healthy ready -n 1000 --json"), "healthy checkout must be processed: {bd_log}");
    assert!(bd_log.contains("checkout-healthy|--actor actor-healthy update vb-healthy --claim"), "healthy bead must be claimed in its own checkout: {bd_log}");
    assert!(!bd_log.contains("update vb-bad --claim"), "missing project bead must not be claimed: {bd_log}");
    assert!(!bd_log.contains("checkout-bad|"), "profile with a missing exact project must not run bead commands: {bd_log}");

    let requests = factory.requests()?;
    assert!(!requests.iter().any(|request| request.path.contains(FAILED_PROJECT)), "no request may target the absent configured project id");
    assert!(!requests.iter().any(|request| request.path.contains(WRONG_PROJECT)), "same-name wrong-id project must not be used as fallback");
    assert!(requests.iter().any(|request| request.path == format!("/web/factory/projects/{HEALTHY_PROJECT}/work-items") && request.method == "POST"), "healthy project must receive its card; requests: {:?}", requests.iter().map(|request| (&request.method, &request.path)).collect::<Vec<_>>());
    assert!(requests.iter().any(|request| request.path.contains(HEALTHY_PROJECT) && request.path.ends_with("/card-beads-vb-healthy/transition")), "healthy card must progress in its configured project");
    assert!(!requests.iter().any(|request| request.path.contains(FAILED_PROJECT) && request.method == "POST"), "healthy work must not be posted to the failed project");
    let healthy_create = requests.iter().find(|request| {
        request.method == "POST"
            && request.path == format!("/web/factory/projects/{HEALTHY_PROJECT}/work-items")
    }).ok_or("healthy project work-item creation is missing")?;
    assert_eq!(
        healthy_create.body.as_ref()
            .and_then(|body| body.get("externalSource"))
            .and_then(|source| source.get("externalId"))
            .and_then(Value::as_str),
        Some("beads:vb-healthy"),
        "healthy project must receive only its own checkout's bead"
    );
    Ok(())
}
