mod agent_streams;
mod agent_surface;
mod bodies;
mod cases;
mod contracts;
mod coverage;
mod costs;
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
mod run_petri;
mod run_lineage;
mod run_models;
mod run_reads;
mod safety;
mod schedules;
mod sockets;
mod v1_misc;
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
    bodies::body(method, &normalize(template))
        .or_else(|| matches!(method, "POST" | "PUT" | "PATCH").then(|| json!({})))
}

pub fn still_empty() -> Vec<String> {
    cases::CASES
        .iter()
        .filter(|(method, path, kind)| {
            matches!(method, &"POST" | &"PUT" | &"PATCH")
                && matches!(kind, Kind::Write | Kind::Stream)
                && bodies::body(method, &normalize(path)).is_none()
        })
        .map(|(method, path, _)| format!("{method} {path}"))
        .collect()
}

#[test]
fn every_write_has_a_real_body_or_a_reason() {
    let covered = flows::covered();
    let exempt: BTreeSet<(String, String)> = flows::NO_BODY
        .iter()
        .map(|(method, path)| ((*method).to_owned(), normalize(path)))
        .collect();
    let open: Vec<String> = still_empty()
        .into_iter()
        .filter(|label| {
            let (method, path) = label.split_once(' ').unwrap_or_default();
            let key = (method.to_owned(), normalize(path));
            !covered.contains(&key) && !exempt.contains(&key)
        })
        .collect();
    assert!(
        open.is_empty(),
        "{} write operations still send {{}} with no flow and no reason:\n{}",
        open.len(),
        open.join("\n")
    );
}

async fn attempt(
    stack: &Stack,
    caller: &Caller,
    method: &str,
    path: &str,
    kind: Kind,
    template: &str,
) -> anyhow::Result<Option<Call>> {
    let body = write_body(method, template);
    let call = stack.call(caller, method, path, body.as_ref());
    if kind == Kind::Stream {
        return Ok(tokio::time::timeout(STREAM_WINDOW, call)
            .await
            .ok()
            .transpose()?);
    }
    Ok(Some(call.await?))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn every_operation_answers_signed_in_and_signed_out() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    stack.stop_recording();
    let project = stack.project("sweep").await?;
    let signed_in = Caller::project(project);
    let mut unjustified_501 = Vec::new();
    let mut server_errors = Vec::new();
    let mut not_json = Vec::new();
    let mut open_anonymous = Vec::new();
    let mut wrong_501 = Vec::new();
    for (method, template, kind) in cases::CASES {
        let label = format!("{method} {template}");
        let path = fill(template, &Uuid::new_v4().to_string());
        let Some(call) = attempt(&stack, &signed_in, method, &path, *kind, template).await? else {
            continue;
        };
        match (kind, call.status) {
            (Kind::Upstream501(_), 501) => {}
            (Kind::Upstream501(line), 400..=499) if line.starts_with("sandbox") => {}
            (Kind::Upstream501(line), status) => {
                wrong_501.push(format!("{label} -> {status} ({line})"))
            }
            (_, 501) => unjustified_501.push(label.clone()),
            (Kind::External, 502 | 503) => {}
            (_, 500..) => server_errors.push(format!("{label} -> {}", call.status)),
            (Kind::Read | Kind::Public, 200..=299)
                if call.json.is_null() && !call.text.trim_start().starts_with('<') =>
            {
                not_json.push(label.clone())
            }
            _ => {}
        }
        if matches!(kind, Kind::Read | Kind::Write | Kind::Stream) {
            if let Some(anonymous) =
                attempt(&stack, &Caller::Anonymous, method, &path, *kind, template).await?
                && !matches!(anonymous.status, 401 | 403)
            {
                open_anonymous.push(format!("{label} -> {}", anonymous.status));
            }
        }
    }
    let report = [
        ("501 without upstream justification", unjustified_501),
        ("wrong answer for justified 501", wrong_501),
        ("server errors", server_errors),
        ("2xx read without JSON", not_json),
        ("answers without sign-in", open_anonymous),
    ]
    .into_iter()
    .filter(|(_, rows)| !rows.is_empty())
    .map(|(title, rows)| format!("{title} ({}):\n{}", rows.len(), rows.join("\n")))
    .collect::<Vec<_>>();
    assert!(report.is_empty(), "{}", report.join("\n\n"));
    Ok(())
}
