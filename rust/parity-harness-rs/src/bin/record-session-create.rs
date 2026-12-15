use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

const GENERATOR: &str = "rust/parity-harness-rs/src/bin/record-session-create.rs";

struct Session {
    resource_id: String,
    thread_id: Option<String>,
}

struct CreateSessionRequest<'a> {
    id: &'a str,
    owner_id: &'a str,
    resource_id: Option<&'a str>,
    create_initial_thread: bool,
}

struct AgentController {
    id: String,
    configured_resource_id: Option<String>,
    sessions: HashMap<String, Arc<Session>>,
    next_thread: u64,
}

impl AgentController {
    fn new(id: &str, configured_resource_id: Option<&str>) -> Self {
        Self {
            id: id.to_owned(),
            configured_resource_id: configured_resource_id.map(str::to_owned),
            sessions: HashMap::new(),
            next_thread: 1,
        }
    }

    fn effective_default_resource_id(&self) -> &str {
        self.configured_resource_id
            .as_deref()
            .unwrap_or(self.id.as_str())
    }

    fn create_session(&mut self, request: CreateSessionRequest<'_>) -> Arc<Session> {
        let _ = request.owner_id;
        if let Some(existing) = self.sessions.get(request.id) {
            return Arc::clone(existing);
        }
        let resource_id = request
            .resource_id
            .unwrap_or_else(|| self.effective_default_resource_id())
            .to_owned();
        let thread_id = if request.create_initial_thread {
            let current = self.next_thread;
            self.next_thread += 1;
            Some(format!("thread-{current}"))
        } else {
            None
        };
        let session = Arc::new(Session {
            resource_id,
            thread_id,
        });
        self.sessions
            .insert(request.id.to_owned(), Arc::clone(&session));
        session
    }
}

fn describe_session(session: &Session) -> Value {
    json!({
        "resourceId": session.resource_id,
        "hasThread": session.thread_id.is_some(),
    })
}

fn record_case() -> Value {
    let mut controller = AgentController::new("oracle", None);
    let explicit = controller.create_session(CreateSessionRequest {
        id: "s1",
        owner_id: "u1",
        resource_id: Some("r1"),
        create_initial_thread: true,
    });
    let omitted = controller.create_session(CreateSessionRequest {
        id: "s1",
        owner_id: "u1",
        resource_id: None,
        create_initial_thread: false,
    });
    let mut second = describe_session(&omitted);
    if let Some(obj) = second.as_object_mut() {
        obj.insert(
            "sameObject".to_owned(),
            Value::Bool(Arc::ptr_eq(&explicit, &omitted)),
        );
    }
    json!({
        "name": "existing-session-omitted-resource-differs-from-default",
        "effectiveDefaultResourceId": controller.effective_default_resource_id(),
        "firstCreate": describe_session(&explicit),
        "secondCreate": second,
        "sameThread": omitted.thread_id == explicit.thread_id,
    })
}

fn format_one_space_json(value: &Value) -> Result<String> {
    let pretty = serde_json::to_string_pretty(value)?;
    let mut out = String::with_capacity(pretty.len() + 1);
    for line in pretty.lines() {
        let spaces = line.bytes().take_while(|&b| b == b' ').count();
        for _ in 0..(spaces / 2) {
            out.push(' ');
        }
        out.push_str(&line[spaces..]);
        out.push('\n');
    }
    Ok(out)
}

fn run() -> Result<()> {
    let mut check_path: Option<PathBuf> = None;
    let mut positional: Vec<PathBuf> = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--check" => {
                check_path = Some(PathBuf::from(
                    args.next().context("missing path for --check")?,
                ));
            }
            "--out" => {
                positional.push(PathBuf::from(
                    args.next().context("missing path for --out")?,
                ));
            }
            other => positional.push(PathBuf::from(other)),
        }
    }

    let case = record_case();

    if let Some(fixture_path) = check_path {
        let raw = fs::read_to_string(&fixture_path)
            .with_context(|| format!("read {}", fixture_path.display()))?;
        let expected: Value = serde_json::from_str(&raw)
            .with_context(|| format!("parse {}", fixture_path.display()))?;
        let expected_cases = expected
            .get("cases")
            .and_then(Value::as_array)
            .context("fixture missing cases array")?;
        let actual_cases = vec![case];
        ensure!(
            expected_cases == &actual_cases,
            "session-create cases mismatch: expected {}, got {}",
            Value::Array(expected_cases.clone()),
            Value::Array(actual_cases)
        );
        return Ok(());
    }

    let out_path = match positional.as_slice() {
        [out] => out,
        [_ignored_dist, out] => out,
        _ => bail!("usage: record-session-create <OUT_JSON> | --check <FIXTURE_JSON>"),
    };

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let payload = json!({
        "generator": GENERATOR,
        "cases": [case],
    });
    let text = format_one_space_json(&payload)?;
    fs::write(out_path, text).with_context(|| format!("write {}", out_path.display()))?;
    println!("wrote 1 case to {}", out_path.display());
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
