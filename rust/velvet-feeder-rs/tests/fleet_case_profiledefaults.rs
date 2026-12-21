#[path = "support/factory_fixture.rs"]
mod factory_fixture;

use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const CONFIGURED_PROJECT_ID: &str = "configured-project-id";
const READY: &str = "[]";

struct ScratchHome(PathBuf);

impl ScratchHome {
    fn new() -> Result<Self, std::io::Error> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(std::io::Error::other)?
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "velvet-feeder-profiledefaults-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("bin"))?;
        fs::create_dir_all(root.join("checkout"))?;
        fs::create_dir_all(root.join("src/velvet-ballistics"))?;
        fs::create_dir_all(root.join("workspace"))?;
        fs::create_dir_all(root.join(".local/state/scarlett"))?;
        fs::write(root.join(".local/state/scarlett/velvet-feeder.json"), "{}")?;
        let log = root.join("bd.log");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> {}\nif [ \"$1\" = \"--actor\" ]; then shift 2; fi\ncase \"$1\" in\n ready) echo '{}' ;;\n show) echo '[{{\"assignee\":null}}]' ;;\nesac\nexit 0\n",
            log.display(), READY
        );
        let bd = root.join("bin/bd");
        fs::write(&bd, script)?;
        fs::set_permissions(&bd, fs::Permissions::from_mode(0o755))?;
        Ok(Self(root))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn config_path(&self) -> PathBuf {
        self.0.join("fleet.json")
    }

    fn bd_log(&self) -> PathBuf {
        self.0.join("bd.log")
    }
}

impl Drop for ScratchHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn lane(home: &ScratchHome, key: &str, project_id: &str, name: &str, suffix: &str) -> Value {
    json!({
        "key": key,
        "projectId": project_id,
        "projectName": name,
        "projectPrefix": name,
        "modelPrefix": "local-5090/",
        "repoId": "fixture-repository",
        "ownerId": "fixture-owner",
        "owner": "Lewis",
        "actor": "scarlett-factory",
        "workspaceRoot": home.path().join(format!("workspace-{suffix}")),
        "checkout": home.path().join(format!("checkout-{suffix}")),
        "stateFile": home.path().join(format!("state-{suffix}/feeder.json")),
        "gpuSlots": 1,
        "maxActive": 2,
        "maxParked": 1,
        "pressure": {
            "lowDiskBytes": 1,
            "lowMemoryBytes": 1,
            "sampleIntervalSecs": 5,
            "maxAgeSecs": 15
        },
        "routes": [{
            "role": "implementer",
            "provider": "ai-deals",
            "model": "auto",
            "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1, "diskBytes": 1}
        }]
    })
}

fn config(lanes: Vec<Value>) -> Value {
    json!({
        "active": true,
        "policy": {
            "globalCap": 4,
            "solLowAutoRatio": 99,
            "budgets": {"builds": 4, "gpuSlots": 4, "memoryBytes": 100, "diskBytes": 100}
        },
        "lanes": lanes
    })
}

fn run(
    home: &ScratchHome,
    factory_url: &str,
    config_path: Option<&Path>,
) -> Result<Output, std::io::Error> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_velvet-feeder"));
    command
        .args(["feed", "--once"])
        .env_clear()
        .env("HOME", home.path())
        .env("PATH", format!("{}:/usr/bin:/bin", home.path().join("bin").display()))
        .env("FACTORY_URL", factory_url)
        .current_dir(home.path().join("src/velvet-ballistics"));
    if let Some(path) = config_path {
        command.env("SCARLETT_FLEET_CONFIG", path);
    }
    command.output()
}

fn write_config(home: &ScratchHome, value: &Value) -> TestResult<PathBuf> {
    let path = home.config_path();
    fs::write(&path, serde_json::to_vec(value)?)?;
    Ok(path)
}

fn normalize_request_id(line: &str) -> String {
    match line.split_once("\"requestId\":\"") {
        Some((head, rest)) => match rest.split_once('\"') {
            Some((_, tail)) => format!("{head}\"requestId\":\"<UUID>\"{tail}"),
            None => line.to_owned(),
        },
        None => line.to_owned(),
    }
}

#[test]
fn duplicate_project_key_checkout_and_state_identity_reject_before_any_side_effect() -> TestResult {
    let home = ScratchHome::new()?;
    let server = factory_fixture::FixtureServer::new();
    let first = lane(&home, "first", "project-a", "Project A", "a");
    let mut second = lane(&home, "second", "project-b", "Project B", "b");
    for path in [
        first["workspaceRoot"].as_str(),
        first["checkout"].as_str(),
        second["workspaceRoot"].as_str(),
        second["checkout"].as_str(),
    ].into_iter().flatten() {
        fs::create_dir_all(path)?;
    }

    let cases = ["projectId", "projectName", "key", "workspaceRoot", "checkout", "stateFile"];
    for duplicate_field in cases {
        second[duplicate_field] = first[duplicate_field].clone();
        let sentinel = b"state must remain unchanged";
        fs::write(home.path().join(".local/state/scarlett/velvet-feeder.json"), sentinel)?;
        if let Some(path) = first["stateFile"].as_str() {
            let state_path = PathBuf::from(path);
            if let Some(parent) = state_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&state_path, sentinel)?;
        }
        let config_path = write_config(&home, &config(vec![first.clone(), second.clone()]))?;

        let output = run(&home, &server.url(), Some(&config_path))?;
        assert!(!output.status.success(), "duplicate {duplicate_field} must fail closed");
        assert!(server.requests().is_empty(), "duplicate {duplicate_field} reached Factory");
        assert!(!home.bd_log().exists(), "duplicate {duplicate_field} invoked bd");
        assert_eq!(fs::read(home.path().join(".local/state/scarlett/velvet-feeder.json"))?, sentinel);
        assert_eq!(fs::read(first["stateFile"].as_str().ok_or("state file path missing")?)?, sentinel);

        match duplicate_field {
            "projectId" => second["projectId"] = json!("project-b"),
            "projectName" => second["projectName"] = json!("Project B"),
            "key" => second["key"] = json!("second"),
            "workspaceRoot" => second["workspaceRoot"] = lane(&home, "second", "project-b", "Project B", "b")["workspaceRoot"].clone(),
            "checkout" => second["checkout"] = lane(&home, "second", "project-b", "Project B", "b")["checkout"].clone(),
            "stateFile" => second["stateFile"] = lane(&home, "second", "project-b", "Project B", "b")["stateFile"].clone(),
            _ => return Err("unexpected duplicate case".into()),
        }
    }
    Ok(())
}

struct IdentityServer {
    url: String,
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl IdentityServer {
    fn new(project_name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}", listener.local_addr()?);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let name = project_name.to_owned();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let recorded = Arc::clone(&recorded);
                let name = name.clone();
                thread::spawn(move || serve_identity(stream, recorded, name));
            }
        });
        Ok(Self { url, requests })
    }

    fn requests(&self) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
        Ok(self.requests.lock().map_err(|_| "fixture lock poisoned")?.clone())
    }
}

fn serve_identity(
    mut stream: TcpStream,
    requests: Arc<Mutex<Vec<(String, String)>>>,
    configured_name: String,
) {
    let Ok((method, path)) = read_identity_request(&mut stream) else { return };
    let Ok(mut recorded) = requests.lock() else { return };
    recorded.push((method.clone(), path.clone()));
    drop(recorded);
    let body = match (method.as_str(), path.as_str()) {
        ("GET", "/web/config/models") => json!({"models":[{"id":"local-5090/model"}]}),
        ("GET", "/web/factory/projects") => json!({"projects":[
            {"id":CONFIGURED_PROJECT_ID,"name":"different-factory-project","defaultModelId":"local-5090/model","modelScope":"factory"},
            {"id":"same-name-impostor","name":configured_name,"defaultModelId":"local-5090/model","modelScope":"factory"},
            {"id":"valid-project-id","name":"valid-project","defaultModelId":"local-5090/model","modelScope":"factory"}
        ]}),
        ("GET", path) if path.ends_with("/source-control-connections") => json!({"connections":[{
            "id":"valid-connection",
            "integrationId":"fixture-integration",
            "installationId":"fixture-installation",
            "repositories":[{"repositoryId":"fixture-repository"}]
        }]}),
        ("GET", path) if path.ends_with("/environment") => json!({"environment":{"repositories":[]}}),
        ("GET", path) if path.ends_with("/boards/work") => json!({"board":{"name":"Work","revision":1,"phases":[]}}),
        ("GET", path) if path.ends_with("/intake-routes") => json!({"intakeRoutes":[]}),
        ("GET", path) if path.ends_with("/work-items") => json!({"workItems":[]}),
        ("GET", path) if path.contains("/decisions?") => json!({"decisions":[]}),
        _ => json!({}),
    };
    let text = body.to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        text.len(), text
    );
    let _ = stream.write_all(response.as_bytes());
}

fn read_identity_request(stream: &mut TcpStream) -> Result<(String, String), Box<dyn std::error::Error>> {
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
    let line = String::from_utf8(bytes[..head_end].to_vec())?;
    let mut parts = line.lines().next().ok_or("missing request line")?.split_whitespace();
    Ok((parts.next().ok_or("missing method")?.to_owned(), parts.next().ok_or("missing path")?.to_owned()))
}

#[test]
fn configured_project_id_name_mismatch_never_uses_same_name_impostor() -> TestResult {
    let home = ScratchHome::new()?;
    let project_name = "The exact configured project";
    let server = IdentityServer::new(project_name)?;
    let mut mismatched = lane(&home, "identity", CONFIGURED_PROJECT_ID, project_name, "identity");
    let mut valid = lane(&home, "valid", "valid-project-id", "valid-project", "valid");
    mismatched["actor"] = json!("mismatched-actor");
    valid["actor"] = json!("valid-actor");
    for path in [
        mismatched["workspaceRoot"].as_str(),
        mismatched["checkout"].as_str(),
        valid["workspaceRoot"].as_str(),
        valid["checkout"].as_str(),
    ].into_iter().flatten() {
        fs::create_dir_all(path)?;
    }
    let config_path = write_config(&home, &config(vec![mismatched, valid]))?;

    let output = run(&home, &server.url, Some(&config_path))?;
    let requests = server.requests()?;

    assert!(!output.status.success(), "an identity mismatch must fail this one-shot pass");
    assert!(requests.iter().any(|(_, path)| path == "/web/factory/projects"), "Factory catalog was not consulted");
    assert!(requests.iter().any(|(_, path)| path.contains("valid-project-id")), "the valid lane following the mismatch was not reconciled: {requests:?}");
    assert!(!requests.iter().any(|(_, path)| path.contains("/configured-project-id/")), "mismatched project received project-specific requests: {requests:?}");
    assert!(requests.iter().all(|(_, path)| !path.contains(CONFIGURED_PROJECT_ID) && !path.contains("same-name-impostor")), "mismatched identity was mutated or same-name impostor was used as fallback: {requests:?}");
    assert!(requests.iter().filter(|(method, _)| method != "GET").all(|(_, path)| !path.contains("same-name-impostor") && !path.contains(CONFIGURED_PROJECT_ID)), "mismatch caused a Factory mutation: {requests:?}");
    let tracker_calls = fs::read_to_string(home.bd_log())?;
    assert!(tracker_calls.lines().any(|call| call == "--actor valid-actor ready -n 1000 --json"), "valid lane did not reach tracker intake: {tracker_calls}");
    assert!(!tracker_calls.lines().any(|call| call.contains("mismatched-actor")), "mismatched lane reached tracker intake: {tracker_calls}");
    Ok(())
}

#[test]
fn duplicate_project_name_rejects_ambiguous_lanes_before_any_side_effect() -> TestResult {
    let home = ScratchHome::new()?;
    let server = factory_fixture::FixtureServer::new();
    let first = lane(&home, "first", "project-a", "Shared project name", "a");
    let second = lane(&home, "second", "project-b", "Shared project name", "b");
    let config_path = write_config(&home, &config(vec![first, second]))?;
    let state_path = home.path().join(".local/state/scarlett/velvet-feeder.json");
    let sentinel = b"legacy state must remain unchanged";
    fs::write(&state_path, sentinel)?;

    let output = run(&home, &server.url(), Some(&config_path))?;

    assert!(!output.status.success(), "ambiguous configured project names must fail closed");
    assert!(server.requests().is_empty(), "ambiguous lanes reached Factory: {:?}", server.requests());
    assert!(!home.bd_log().exists(), "ambiguous lanes invoked bd");
    assert_eq!(fs::read(state_path)?, sentinel);
    Ok(())
}

#[test]
fn unset_fleet_config_preserves_legacy_two_lane_api_and_tracker_behavior() -> TestResult {
    let home = ScratchHome::new()?;
    let server = factory_fixture::FixtureServer::new();
    let output = run(&home, &server.url(), None)?;
    let requests: Vec<String> = server
        .requests()
        .iter()
        .map(|request| {
            let body = request.body.as_ref().map_or(String::new(), Value::to_string);
            normalize_request_id(&format!("{} {} {body}", request.method, request.path).trim_end())
        })
        .collect();
    let expected: Value = serde_json::from_str(include_str!("fixtures/feed_scenarios.json"))?;
    let expected_requests: Vec<String> = expected["scenarios"]["no_ready_beads"]["requests"]
        .as_array()
        .ok_or("missing legacy request recording")?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let bd_calls = fs::read_to_string(home.bd_log())?;

    assert!(output.status.success(), "legacy pass failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(requests, expected_requests, "unset config must preserve the recorded two-lane Factory API sequence");
    assert_eq!(bd_calls.lines().collect::<Vec<_>>(), ["--actor scarlett-factory ready -n 1000 --json"]);
    Ok(())
}
