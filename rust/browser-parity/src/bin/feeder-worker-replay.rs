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
    legacy: Vec<Value>,
    decisions: Vec<Value>,
}

fn fixtures(scenario: &str) -> Fixtures {
    let [first, second] = WORK_MODELS;
    let claimed = json!({"assignee": ACTOR, "status": "in_progress"});
    if scenario == "create-failure" {
        return Fixtures {
            beads: vec![bead("vb-create", json!({}))],
            current: vec![],
            legacy: vec![],
            decisions: vec![],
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
                    json!({"priority": 0,
                    "description": "A real fixture description.  "}),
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
            legacy: vec![card("vb-legacy", "intake", json!({}))],
            decisions: vec![],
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
            legacy: vec![card("vb-done", "done", json!({}))],
            decisions: vec![],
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
    beads.push(bead("vb-intake", claimed.clone()));
    let mut current = vec![card(
        "vb-intake",
        "intake",
        json!({"metadata": {"workerModelId": second}}),
    )];
    current.extend(
        cases
            .iter()
            .map(|(id, _, _)| card(id, "execute", json!({"metadata": {"workerModelId": first}}))),
    );
    let decisions = cases
        .iter()
        .map(|(id, can_retry, created_at)| {
            json!({
                "id": format!("decision-{id}"), "workItemId": format!("card-{id}"),
                "role": "execute", "status": "failed", "failureCode": "runner-failed",
                "lastError": "Fixture runner error", "canRetry": can_retry,
                "createdAt": created_at,
            })
        })
        .collect();
    Fixtures {
        beads,
        current,
        legacy: vec![],
        decisions,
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

struct Factory {
    scenario: String,
    project: Value,
    repositories: Value,
    board: Value,
    intake_routes: Value,
    current: Vec<Value>,
    legacy: Vec<Value>,
    decisions: Vec<Value>,
    transient_retried: bool,
    create_failed: bool,
}

impl Factory {
    fn new(scenario: &str, fixtures: Fixtures) -> Self {
        let gate =
            json!({"field": "pullRequest.fromFactory", "operator": "equals", "value": false});
        let draft = |value: bool| json!({"field": "pullRequest.draft", "operator": "equals", "value": value});
        Self {
            scenario: scenario.to_owned(),
            project: json!({"id": WORK_PROJECT, "defaultModelId": null, "modelScope": "project"}),
            repositories: json!([{"projectRepositoryId": "fixture-repository", "setupCommand": null}]),
            board: json!({"name": "Fixture Work", "revision": 3, "phases": [
                {"key": "planning", "kind": "working", "runner": {"instructions": "stale"},
                    "exitTool": {"id": "submit_plan"}},
                {"key": "execute", "kind": "working", "runner": {"instructions": "stale",
                    "goal": {"objective": "Build", "maxRuns": 2}}},
                {"key": "pr-review", "kind": "working", "runner": {"instructions": "stale",
                    "model": "leave-in-place"},
                    "outcomes": [{"key": "rest", "label": "Old review outcome", "to": "intake"}]},
            ]}),
            intake_routes: json!([
                {"id": "pull-route", "name": ROUTE, "revision": 5, "enabled": false,
                    "when": {"operator": "OR", "conditions": [draft(false)]}},
                {"id": "outside-route", "name": "Pull requests from outside authors wait in Intake",
                    "revision": 9, "enabled": false,
                    "when": {"operator": "AND", "conditions": [gate, draft(true)]}},
            ]),
            current: fixtures.current,
            legacy: fixtures.legacy,
            decisions: fixtures.decisions,
            transient_retried: false,
            create_failed: false,
        }
    }

    fn handle(&mut self, method: &str, path: &str, body: &Value) -> Result<Reply, String> {
        let work = work();
        let legacy = format!("/web/factory/projects/{LEGACY_WORK_PROJECT}");
        if method == "GET" {
            if path == "/web/config/models" {
                let models: Vec<Value> = if self.scenario == "settle" {
                    vec![]
                } else {
                    WORK_MODELS.iter().map(|id| json!({"id": id})).collect()
                };
                return Ok(Reply::Body(json!({"models": models})));
            }
            if path == "/web/factory/projects" {
                let legacy_project = json!({"id": LEGACY_WORK_PROJECT});
                return Ok(Reply::Body(
                    json!({"projects": [self.project, legacy_project]}),
                ));
            }
            if path == format!("{work}/environment") {
                return Ok(Reply::Body(
                    json!({"environment": {"repositories": self.repositories}}),
                ));
            }
            if path == format!("{work}/boards/work") {
                return Ok(Reply::Body(json!({"board": self.board})));
            }
            if path == format!("{work}/intake-routes") {
                return Ok(Reply::Body(json!({"intakeRoutes": self.intake_routes})));
            }
            if path == format!("{work}/work-items") {
                return Ok(Reply::Body(json!({"workItems": self.current})));
            }
            if path == format!("{legacy}/work-items") {
                return Ok(Reply::Body(json!({"workItems": self.legacy})));
            }
            if path == format!("{work}/decisions?limit=50") {
                let first: Vec<Value> = self.decisions.iter().take(2).cloned().collect();
                let mut page = json!({"decisions": first});
                if self.decisions.len() > 2 {
                    page["nextCursor"] = json!("fixture-page-2");
                }
                return Ok(Reply::Body(page));
            }
            if path == format!("{work}/decisions?limit=50&before=fixture-page-2") {
                let rest: Vec<Value> = self.decisions.iter().skip(2).cloned().collect();
                return Ok(Reply::Body(json!({"decisions": rest})));
            }
        }
        if method == "PATCH" {
            if path == work {
                merge_into(&mut self.project, body);
                return Ok(Reply::Body(json!({})));
            }
            if path == format!("{work}/environment") {
                let patch = body["repositories"][0].clone();
                merge_into(&mut self.repositories[0], &patch);
                return Ok(Reply::Body(json!({})));
            }
            if path == format!("{work}/boards/work") {
                return Ok(patch_record(&mut self.board, body));
            }
            let found = self.intake_routes.as_array_mut().and_then(|routes| {
                routes.iter_mut().find(|route| {
                    path == format!(
                        "{work}/intake-routes/{}",
                        route["id"].as_str().unwrap_or_default()
                    )
                })
            });
            if let Some(route) = found {
                return Ok(patch_record(route, body));
            }
        }
        if method == "POST" {
            if path == format!("{work}/work-items") {
                let Some(id) = bead_id(
                    body.pointer("/externalSource/externalId")
                        .and_then(Value::as_str),
                ) else {
                    return Ok(Reply::Fail(409, "missing or duplicate bead source"));
                };
                let card_id = format!("card-{id}");
                if self
                    .current
                    .iter()
                    .any(|card| card["id"].as_str() == Some(card_id.as_str()))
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
                self.current.push(item.clone());
                return Ok(Reply::Body(json!({"workItem": item})));
            }
            if path.ends_with("/transition") {
                let Some(item) = self.current.iter_mut().find(|card| {
                    path == format!(
                        "{work}/work-items/{}/transition",
                        card["id"].as_str().unwrap_or_default()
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
            if path == format!("{work}/decisions/decision-vb-refused/retry") {
                return Ok(Reply::Fail(422, "fixture cannot retry this decision"));
            }
            if path == format!("{work}/decisions/decision-vb-transient/retry") {
                if !self.transient_retried {
                    self.transient_retried = true;
                    return Ok(Reply::Fail(429, "fixture rate limit"));
                }
                if let Some(decision) = self
                    .decisions
                    .iter_mut()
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
