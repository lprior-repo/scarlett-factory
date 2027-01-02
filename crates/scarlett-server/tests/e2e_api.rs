mod agent_streams;
mod agent_surface;
mod bodies;
mod body_assertions;
mod cases;
mod contracts;
mod costs;
mod coverage;
mod data_surface;
#[allow(dead_code)]
mod e2e_support;
mod fabro;
mod fire_crash;
mod flows;
mod isolation;
mod journeys;
mod run_artifacts;
mod run_controls;
mod run_lineage;
mod run_models;
mod run_petri;
mod run_reads;
mod safety;
mod schedules;
mod sockets;
mod stored_surface;
mod v1_misc;
mod web_surface;
mod webfs;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use e2e_support::{Call, Caller, Stack};
use serde_json::{Value, json};
use uuid::Uuid;

const REGISTRY: &str = include_str!("../src/api/factory-route-registry.generated.rs");
const OPERATIONS: &str = include_str!("../src/api/parity/operations.rs");
const STREAM_WINDOW: Duration = Duration::from_secs(5);
const DB_GATE: &str =
    "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Public,
    Read,
    Write,
    Stream,
    External,
    Upstream501(&'static str),
    Exact(u16),
    Sandbox(u16),
}

pub fn normalize(path: &str) -> String {
    path.split('/')
        .map(|part| {
            if part.starts_with(':') || part.starts_with('{') {
                "*"
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(key)? + key.len();
    let rest = line.get(start..)?;
    rest.get(..rest.find('"')?)
}

fn expand(method: &str) -> Vec<String> {
    if method == "ALL" {
        vec!["GET".to_owned(), "POST".to_owned()]
    } else {
        vec![method.to_owned()]
    }
}

pub fn registered_operations() -> BTreeMap<(String, String), String> {
    let mut found = BTreeMap::new();
    let mut method = None;
    for line in REGISTRY.lines() {
        if let Some(value) = quoted(line, "method: \"") {
            method = Some(value);
        }
        if let (Some(path), Some(value)) = (quoted(line, "path: \""), method) {
            for verb in expand(value) {
                found.insert((verb, normalize(path)), format!("{value} {path}"));
            }
            method = None;
        }
    }
    let (mut name, mut verb, mut target) = (None, None, None);
    for line in OPERATIONS.lines() {
        name = quoted(line, "operation: \"").or(name);
        verb = quoted(line, "method: \"").or(verb);
        target = quoted(line, "path: \"").or(target);
        if line.contains("body_limit:") {
            if let (Some(name), Some(verb), Some(target)) = (name, verb, target) {
                for item in expand(verb) {
                    found.insert((item, normalize(target)), format!("{name} {verb} {target}"));
                }
            }
            (name, verb, target) = (None, None, None);
        }
    }
    found
}

#[test]
fn every_registered_operation_has_a_case() {
    let registered = registered_operations();
    assert!(
        registered.len() > 700,
        "registry parsed: {}",
        registered.len()
    );
    let covered: BTreeSet<(String, String)> = cases::CASES
        .iter()
        .map(|(method, path, _)| ((*method).to_owned(), normalize(path)))
        .collect();
    let missing: Vec<&String> = registered
        .iter()
        .filter(|(key, _)| !covered.contains(*key))
        .map(|(_, label)| label)
        .collect();
    assert!(
        missing.is_empty(),
        "operations without an e2e case:\n{}",
        missing
            .iter()
            .map(|label| label.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
    let stale: Vec<String> = covered
        .iter()
        .filter(|key| !registered.contains_key(*key))
        .map(|(method, path)| format!("{method} {path}"))
        .collect();
    assert!(
        stale.is_empty(),
        "cases for unregistered operations:\n{}",
        stale.join("\n")
    );
}

pub fn fill(path: &str, value: &str) -> String {
    path.split('/')
        .map(|part| {
            if part.starts_with(':') || part.starts_with('{') {
                value
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn write_body(method: &str, template: &str) -> Option<Value> {
    let path = normalize(template);
    bodies::body(method, &path).or_else(|| flows::body(method, &path))
}

pub fn still_empty() -> Vec<String> {
    cases::CASES
        .iter()
        .filter(|(method, path, kind)| {
            matches!(method, &"POST" | &"PUT" | &"PATCH")
                && matches!(kind, Kind::Write | Kind::Stream)
                && bodies::body(method, &normalize(path)).is_none()
                && flows::body(method, &normalize(path)).is_none()
        })
        .map(|(method, path, _)| format!("{method} {path}"))
        .collect()
}

#[test]
fn every_write_has_a_real_body_or_an_explicit_empty_body_step() {
    let open: Vec<String> = still_empty()
        .into_iter()
        .filter(|label| {
            let (method, path) = label.split_once(' ').unwrap_or_default();
            !no_body(method, path) && !flows::empty_json(method, path)
        })
        .collect();
    assert!(
        open.is_empty(),
        "{} write operations have no real body or explicit no-body flow step:\n{}",
        open.len(),
        open.join("\n")
    );
}

async fn attempt(
    stack: &Stack,
    caller: &Caller,
    method: &str,
    path: &str,
    _kind: Kind,
    template: &str,
) -> anyhow::Result<Option<Call>> {
    let body = write_body(method, template);
    let call = stack.call(caller, method, path, body.as_ref());
    Ok(Some(call.await?))
}

async fn stream_probe(
    stack: &Stack,
    caller: &Caller,
    method: &str,
    path: &str,
    template: &str,
) -> anyhow::Result<Option<(u16, rig_reqwest::reqwest::header::HeaderMap)>> {
    let body = write_body(method, template);
    let probe = stack.probe_headers(caller, method, path, body.as_ref());
    Ok(tokio::time::timeout(STREAM_WINDOW, probe).await.ok().transpose()?)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn every_operation_answers_signed_in_and_signed_out() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    let project = stack.project("sweep").await?;
    let signed_in = Caller::project(project);
    let mut unjustified_501 = Vec::new();
    let mut server_errors = Vec::new();
    let mut not_json = Vec::new();
    let mut open_anonymous = Vec::new();
    let mut wrong_501 = Vec::new();
    let mut unexpected = Vec::new();
    let mut stream_timeouts = Vec::new();
    for (method, template, kind) in cases::CASES {
        let label = format!("{method} {template}");
        let path = fill(template, &Uuid::new_v4().to_string());
        if *kind == Kind::Stream {
            let Some((status, headers)) =
                stream_probe(&stack, &signed_in, method, &path, template).await?
            else {
                stream_timeouts.push(format!("{label} (stream timeout before headers)"));
                continue;
            };
            let accepted = status == 200
                && headers
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|ct| ct.contains("text/event-stream"));
            if !accepted {
                if status >= 500 {
                    server_errors.push(format!("{label} -> {status} (kind {kind:?})"));
                } else {
                    unexpected.push(format!("{label} -> {status} (kind {kind:?})"));
                }
            }
            if matches!(kind, Kind::Read | Kind::Write | Kind::Stream) {
                match stream_probe(&stack, &Caller::Anonymous, method, &path, template).await? {
                    None => {
                        stream_timeouts.push(format!("{label} (anonymous stream timeout before headers)"))
                    }
                    Some((status, _)) => {
                        if !matches!(status, 401 | 403) {
                            open_anonymous.push(format!("{label} -> {status}"));
                        }
                    }
                }
            }
            continue;
        }
        let Some(call) = attempt(&stack, &signed_in, method, &path, *kind, template).await? else {
            stream_timeouts.push(format!("{label} (stream timeout before headers)"));
            continue;
        };
        let accepted = match (kind, call.status) {
            (Kind::Upstream501(line), 501) => true,
            (Kind::Upstream501(line), status) if line.starts_with("sandbox:") => {
                let want: Option<u16> = line.rsplit(':').next().and_then(|n| n.parse().ok());
                match want {
                    Some(want) => {
                        if status == want {
                            true
                        } else {
                            wrong_501.push(format!("{label} -> {status} (sandbox:{want})"));
                            false
                        }
                    }
                    None => {
                        wrong_501.push(format!("{label} -> {status} ({line})"));
                        false
                    }
                }
            }
            (Kind::Upstream501(line), status) => {
                wrong_501.push(format!("{label} -> {status} ({line})"));
                false
            }
            (_, 501) => {
                unjustified_501.push(label.clone());
                false
            }
            (Kind::External, 502 | 503) => true,
            (Kind::External, _) => false,
            (Kind::Read | Kind::Public | Kind::Write, 200..=299) => {
                if call.json.is_null() && !call.text.trim_start().starts_with('<') {
                    not_json.push(label.clone());
                }
                true
            }
            (Kind::Exact(want), status) => status == want,
            (Kind::Sandbox(want), status) => status == want,
            (Kind::Read | Kind::Public | Kind::Write, _) => false,
            (_, _) => false,
        };
        if accepted {
            call.confirm();
        } else if call.status >= 500 {
            server_errors.push(format!("{label} -> {} (kind {kind:?})", call.status));
        } else if !matches!(kind, Kind::Upstream501(_) | Kind::Stream) && call.status != 501 {
            unexpected.push(format!("{label} -> {} (kind {kind:?})", call.status));
        }
        if matches!(kind, Kind::Read | Kind::Write) {
            match attempt(&stack, &Caller::Anonymous, method, &path, *kind, template).await? {
                None => {
                    stream_timeouts.push(format!("{label} (anonymous stream timeout before headers)"))
                }
                Some(anonymous) => {
                    if matches!(anonymous.status, 401 | 403) {
                        anonymous.confirm();
                    } else {
                        open_anonymous.push(format!("{label} -> {}", anonymous.status));
                    }
                }
            }
        }
    }
    let report = [
        ("501 without upstream justification", unjustified_501),
        ("wrong answer for justified 501", wrong_501),
        ("server errors", server_errors),
        ("unexpected status", unexpected),
        ("2xx read without JSON", not_json),
        ("answers without sign-in", open_anonymous),
        ("stream timeout before headers", stream_timeouts),
    ]
    .into_iter()
    .filter(|(_, rows)| !rows.is_empty())
    .map(|(title, rows)| format!("{title} ({}):\n{}", rows.len(), rows.join("\n")))
    .collect::<Vec<_>>();
    assert!(report.is_empty(), "{}", report.join("\n\n"));
    Ok(())
}
