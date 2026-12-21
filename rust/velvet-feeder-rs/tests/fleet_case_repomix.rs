use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ISSUE_ID: &str = "vb-abc1";
const PROJECT_A: &str = "25f2524e-439f-4a78-b524-c13801228531";
const PROJECT_B: &str = "25f2524e-439f-4a78-b524-c13801228532";

struct Scratch(PathBuf);
static NEXT_SCRATCH: AtomicUsize = AtomicUsize::new(0);

impl Scratch {
    fn new() -> TestResult<Self> {
        let path = std::env::temp_dir().join(format!(
            "velvet-feeder-repomix-{}-{}",
            std::process::id(),
            NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
        ));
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
    fn new(wrong_repository: bool) -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}", listener.local_addr()?);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = Arc::clone(&recorded);
                let _ =
                    thread::Builder::new().spawn(move || serve(stream, state, wrong_repository));
            }
        });
        Ok(Self { url, requests })
    }

    fn requests(&self) -> Result<Vec<RecordedRequest>, std::io::Error> {
        self.requests
            .lock()
            .map(|requests| requests.clone())
            .map_err(|_| std::io::Error::other("Factory fixture request log was poisoned"))
    }
}

fn serve(
    mut stream: TcpStream,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    wrong_repository: bool,
) -> TestResult {
    let request = read_request(&mut stream)?;
    if let Ok(mut recorded) = requests.lock() {
        recorded.push(request.clone());
    }
    let response = response(&request, wrong_repository);
    let body = response.to_string();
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
            return Err(
                std::io::Error::other("Factory fixture received an incomplete request").into(),
            );
        }
        bytes.extend_from_slice(&chunk[..count]);
    };
    let head = String::from_utf8(bytes[..head_end].to_vec())?;
    let mut lines = head.split("\r\n");
    let mut first = lines
        .next()
        .ok_or("request has no request line")?
        .split_whitespace();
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
            return Err(
                std::io::Error::other("Factory fixture received a truncated request body").into(),
            );
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    let body = (content_length > 0)
        .then(|| serde_json::from_slice(&bytes[body_start..body_start + content_length]))
        .transpose()?;
    Ok(RecordedRequest { method, path, body })
}

fn response(request: &RecordedRequest, wrong_repository: bool) -> Value {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/web/config/models") => json!({"models": [
            {"id": "ai-deals/auto"},
            {"id": "local-5090/qwen3.8-27b-uncensored"},
            {"id": "local-3090/qwen3.8-27b-uncensored"}
        ]}),
        ("GET", "/web/factory/projects") => json!({"projects": [
            {"id": PROJECT_A, "name": "repomix-alpha"},
            {"id": PROJECT_B, "name": "repomix-beta"}
        ]}),
        ("GET", path) if path.ends_with("/source-control-connections") => json!({"connections": [{
            "id": format!("connection-{}", lane(path)),
            "integrationId": "fixture-integration",
            "installationId": "fixture-installation",
            "repositories": [{"repositoryId": format!("repository-{}", lane(path))}]
        }]}),
        ("GET", path) if path.ends_with("/environment") => {
            if wrong_repository && path.contains(PROJECT_A) {
                json!({"environment": {"repositories": [{
                    "projectRepositoryId": "existing-alpha-repository",
                    "repositoryId": "repository-unexpected",
                    "setupCommand": "fixture-command"
                }]}})
            } else {
                json!({"environment": {"repositories": []}})
            }
        }
        ("POST", path) if path.ends_with("/source-control-connections") => {
            json!({"connection": {"id": format!("new-connection-{}", lane(path))}})
        }
        ("POST", path)
            if path.contains("/source-control-connections/") && path.ends_with("/repositories") =>
        {
            json!({})
        }
        ("GET", path) if path.ends_with("/boards/work") => json!({"board": {
            "name": "Work", "description": null, "revision": 1, "phases": []
        }}),
        ("GET", path) if path.ends_with("/intake-routes") => json!({"intakeRoutes": []}),
        ("GET", path) if path.ends_with("/work-items") => json!({"workItems": []}),
        ("GET", path) if path.contains("/decisions?") => json!({"decisions": []}),
        ("POST", path) if path.ends_with("/work-items") => {
            let side = lane(path);
            json!({"workItem": {
                "id": format!("card-{side}"),
                "title": format!("[{ISSUE_ID}] Add widget"),
                "revision": 1,
                "stages": ["intake"],
                "stageHistory": []
            }})
        }
        _ => json!({}),
    }
}

fn lane(path: &str) -> &'static str {
    if path.contains(PROJECT_A) {
        "alpha"
    } else {
        "beta"
    }
}

fn lane_config(key: &str, project_id: &str, project_name: &str, side: &str, root: &Path) -> Value {
    json!({
        "key": key,
        "projectId": project_id,
        "projectName": project_name,
        "projectPrefix": format!("repomix-{side}"),
        "modelPrefix": "ai-deals/",
        "repoId": format!("repository-{side}"),
        "ownerId": format!("owner-{side}"),
        "owner": format!("owner-{side}"),
        "actor": format!("actor-{side}"),
        "workspaceRoot": root.join(format!("workspace-{side}")),
        "checkout": root.join(format!("checkout-{side}")),
        "stateFile": root.join(format!("state-{side}/feeder.json")),
        "gpuSlots": 1,
        "maxActive": 2,
        "maxParked": 2,
        "pressure": {
            "lowDiskBytes": 1,
            "lowMemoryBytes": 1,
            "sampleIntervalSecs": 5,
            "maxAgeSecs": 15
        },
        "routes": [{
            "role": "work",
            "provider": "ai-deals",
            "model": "auto",
            "resources": {
                "builds": 1,
                "gpuSlots": 1,
                "memoryBytes": 1,
                "diskBytes": 1
            }
        }]
    })
}

fn prepare_stubs(root: &Path) -> TestResult {
    fs::create_dir_all(root.join("bin"))?;
    let script = format!(
        "#!/bin/sh\nprintf '%s|%s\\n' \"$PWD\" \"$*\" >> '{}'\nif [ \"$1\" = \"--actor\" ]; then shift 2; fi\ncase \"$PWD\" in */checkout-alpha) side=alpha ;; *) side=beta ;; esac\ncase \"$1\" in\n  ready) printf '%s\\n' '{}' ;;\n  show) printf '[{{\"id\":\"{}\",\"title\":\"Add widget\",\"description\":\"Implement the shared issue in this repository\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"actor-%s\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]\\n' \"$side\" ;;\nesac\nexit 0\n",
        root.join("bd.log").display(),
        serde_json::to_string(&json!([{
            "id": ISSUE_ID,
            "title": "Add widget",
            "description": "Implement the shared issue in this repository",
            "priority": 1,
            "issue_type": "task",
            "status": "open",
            "created_at": "2026-01-01T00:00:00Z"
        }]))?,
        ISSUE_ID
    );
    let stub = root.join("bin/bd");
    fs::write(&stub, script)?;
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755))?;
    for side in ["alpha", "beta"] {
        fs::create_dir_all(root.join(format!("checkout-{side}")))?;
        fs::create_dir_all(root.join(format!("workspace-{side}")))?;
    }
    Ok(())
}

fn initial_state(side: &str) -> Value {
    json!({
        "settled": {(format!("card-seed-{side}")): "closed"},
        "pushPending": true,
        (format!("privateMarker{side}")): format!("state-for-{side}")
    })
}

#[test]
fn configured_project_with_wrong_existing_repository_fails_closed() -> TestResult {
    let scratch = Scratch::new()?;
    let root = scratch.path();
    prepare_stubs(root)?;
    let config_path = root.join("fleet-wrong-repository.json");
    let config = json!({
        "active": true,
        "policy": {
            "globalCap": 2,
            "solLowAutoRatio": 99,
            "budgets": {
                "builds": 2,
                "gpuSlots": 2,
                "memoryBytes": 2,
                "diskBytes": 2
            }
        },
        "lanes": [lane_config("alpha", PROJECT_A, "repomix-alpha", "alpha", root)]
    });
    fs::write(&config_path, serde_json::to_vec(&config)?)?;
    let factory = Factory::new(true)?;
    let output = Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .args(["feed", "--once"])
        .env("HOME", root)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("bin").display()),
        )
        .env("FACTORY_URL", &factory.url)
        .env("SCARLETT_FLEET_CONFIG", &config_path)
        .current_dir(root)
        .output()?;

    assert_ne!(
        output.status.code(),
        Some(0),
        "unexpected configured repo must fail closed"
    );
    let requests = factory.requests()?;
    assert!(
        requests.iter().any(|request| {
            request.method == "GET"
                && request.path == format!("/web/factory/projects/{PROJECT_A}/environment")
        }),
        "fixture must exercise the configured project's existing repository"
    );
    assert!(
        !requests.iter().any(|request| {
            request.method == "POST"
                && request.path == format!("/web/factory/projects/{PROJECT_A}/work-items")
        }),
        "the mismatched project's configured repo must not create a work item"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.method == "POST" && request.path.ends_with("/repositories")),
        "a mismatched existing repository must not be relinked silently"
    );
    Ok(())
}

#[test]
fn identical_issue_ids_are_claimed_and_dispatched_in_independent_repo_lanes() -> TestResult {
    let scratch = Scratch::new()?;
    let root = scratch.path();
    prepare_stubs(root)?;
    let config_path = root.join("fleet.json");
    let config = json!({
        "active": true,
        "policy": {
            "globalCap": 2,
            "solLowAutoRatio": 99,
            "budgets": {
                "builds": 2,
                "gpuSlots": 2,
                "memoryBytes": 2,
                "diskBytes": 2
            }
        },
        "lanes": [
            lane_config("alpha", PROJECT_A, "repomix-alpha", "alpha", root),
            lane_config("beta", PROJECT_B, "repomix-beta", "beta", root)
        ]
    });
    fs::write(&config_path, serde_json::to_vec(&config)?)?;
    let state_a = root.join("state-alpha/feeder.json");
    let state_b = root.join("state-beta/feeder.json");
    fs::create_dir_all(state_a.parent().ok_or("alpha state lacks parent")?)?;
    fs::create_dir_all(state_b.parent().ok_or("beta state lacks parent")?)?;
    fs::write(&state_a, serde_json::to_vec(&initial_state("Alpha"))?)?;
    fs::write(&state_b, serde_json::to_vec(&initial_state("Beta"))?)?;

    let factory = Factory::new(false)?;
    let output = Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .args(["feed", "--once"])
        .env("HOME", root)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("bin").display()),
        )
        .env("FACTORY_URL", &factory.url)
        .env("SCARLETT_FLEET_CONFIG", &config_path)
        .current_dir(root)
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let log = fs::read_to_string(root.join("bd.log"))?;
    for (side, checkout) in [("alpha", "checkout-alpha"), ("beta", "checkout-beta")] {
        let ready = format!("{}/{checkout}|", root.display());
        assert!(
            log.lines()
                .any(|line| line.starts_with(&ready) && line.contains(" ready -n 1000 --json")),
            "missing lane-local ready call for {side}: {log}"
        );
        assert!(
            log.lines().any(|line| {
                line.starts_with(&format!(
                    "{}/{checkout}|--actor actor-{side} update {ISSUE_ID} --claim",
                    root.display()
                ))
            }),
            "missing lane-local claim for {side}: {log}"
        );
        assert!(
            log.lines().any(|line| {
                line.starts_with(&format!(
                    "{}/{checkout}|--actor actor-{side} show {ISSUE_ID} --json",
                    root.display()
                ))
            }),
            "missing lane-local identity confirmation for {side}: {log}"
        );
        let other_side = if side == "alpha" { "beta" } else { "alpha" };
        assert!(
            !log.lines().any(|line| {
                line.starts_with(&format!(
                    "{}/{checkout}|--actor actor-{other_side} ",
                    root.display()
                ))
            }),
            "{side} checkout must not use the other lane's actor: {log}"
        );
        assert!(
            log.lines().any(
                |line| line.starts_with(&format!("{}/{checkout}|", root.display()))
                    && line.contains(&format!(" show {ISSUE_ID} --json"))
            ),
            "same issue must be independently confirmed in {side} checkout: {log}"
        );
        assert!(
            log.lines().any(
                |line| line.starts_with(&format!("{}/{checkout}|", root.display()))
                    && line.ends_with("dolt push")
            ),
            "missing per-lane durable state push for {side}: {log}"
        );
    }

    let requests = factory.requests()?;
    for (project, side) in [(PROJECT_A, "alpha"), (PROJECT_B, "beta")] {
        let create = requests
            .iter()
            .find(|request| {
                request.method == "POST"
                    && request.path == format!("/web/factory/projects/{project}/work-items")
            })
            .ok_or_else(|| format!("missing work-item creation for {side}"))?;
        assert_eq!(
            create
                .body
                .as_ref()
                .and_then(|body| body["externalSource"]["externalId"].as_str()),
            Some("beads:vb-abc1"),
            "{side} project must receive the same issue identity"
        );
        let linked_repository = requests
            .iter()
            .find(|request| {
                request.method == "POST"
                    && request.path.ends_with("/repositories")
                    && request.path.contains(project)
            })
            .ok_or_else(|| format!("missing repo link for {side}"))?;
        assert_eq!(
            linked_repository
                .body
                .as_ref()
                .and_then(|body| body["repositoryId"].as_str()),
            Some(if side == "alpha" {
                "repository-alpha"
            } else {
                "repository-beta"
            }),
            "{side} Factory project must link its configured repo"
        );
        assert!(
            requests.iter().any(|request| {
                request.method == "POST"
                    && request.path
                        == format!(
                            "/web/factory/projects/{project}/work-items/card-{side}/transition"
                        )
            }),
            "card for {side} must be dispatched only in its project"
        );
    }
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.method == "POST" && request.path.ends_with("/work-items"))
            .count(),
        2,
        "each independently configured repo should create its own card"
    );

    let final_a: Value = serde_json::from_slice(&fs::read(state_a)?)?;
    let final_b: Value = serde_json::from_slice(&fs::read(state_b)?)?;
    assert_eq!(final_a["settled"]["card-seed-Alpha"], "closed");
    assert_eq!(final_b["settled"]["card-seed-Beta"], "closed");
    assert!(final_a["settled"].get("card-seed-Beta").is_none());
    assert!(final_b["settled"].get("card-seed-Alpha").is_none());
    assert_eq!(final_a["privateMarkerAlpha"], "state-for-Alpha");
    assert_eq!(final_b["privateMarkerBeta"], "state-for-Beta");
    assert_eq!(
        final_a["pushPending"], false,
        "alpha state file must record its push acknowledgement"
    );
    assert_eq!(
        final_b["pushPending"], false,
        "beta state file must record its push acknowledgement"
    );
    assert!(
        final_a.get("admissions").is_none(),
        "alpha should finish its own admission"
    );
    assert!(
        final_b.get("admissions").is_none(),
        "beta should finish its own admission"
    );
    Ok(())
}
