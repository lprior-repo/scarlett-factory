mod agents;
mod boards;
mod controller;
#[path = "run_api_config.rs"]
mod run_api_config;
mod observability;
mod runs;
mod webfactory;
mod workflows;

use std::collections::HashMap;

use serde_json::Value;

use crate::e2e_support::{Caller, Stack};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BodyKind {
    Json,
    EmptyJson,
    None,
}

pub struct Step {
    pub op: &'static str,
    pub path: String,
    pub body: Option<Value>,
    pub body_kind: BodyKind,
    pub status: Vec<u16>,
    pub save: Vec<(&'static str, &'static str)>,
    pub has: Vec<(&'static str, Value)>,
    pub text: Vec<(&'static str, String)>,
    pub read: Vec<(String, &'static str, Value)>,
    pub local: bool,
    pub headers: Vec<(&'static str, String)>,
}

impl Step {
    pub fn new(op: &'static str, path: &str, body: Option<Value>) -> Self {
        Self {
            op,
            path: path.to_owned(),
            body_kind: match &body {
                Some(body) if body.as_object().is_some_and(|body| body.is_empty()) => {
                    BodyKind::EmptyJson
                }
                Some(_) => BodyKind::Json,
                None => BodyKind::None,
            },
            body,
            status: vec![200],
            save: Vec::new(),
            has: Vec::new(),
            text: Vec::new(),
            read: Vec::new(),
            local: false,
            headers: Vec::new(),
        }
    }

    pub fn empty_json(mut self) -> Self {
        self.body = Some(Value::Object(Default::default()));
        self.body_kind = BodyKind::EmptyJson;
        self
    }

    pub fn status(mut self, codes: &[u16]) -> Self {
        self.status = codes.to_vec();
        self
    }

    pub fn save(mut self, name: &'static str, pointer: &'static str) -> Self {
        self.save.push((name, pointer));
        self
    }

    pub fn has(mut self, pointer: &'static str, value: Value) -> Self {
        self.has.push((pointer, value));
        self
    }

    pub fn text(mut self, value: &str) -> Self {
        self.text.push(("", value.to_owned()));
        self
    }

    pub fn read(mut self, path: &str, pointer: &'static str, value: Value) -> Self {
        self.read.push((path.to_owned(), pointer, value));
        self
    }

    pub fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_owned()));
        self
    }

    pub fn local(mut self) -> Self {
        self.local = true;
        self
    }

    pub fn method(&self) -> &str {
        self.op.split(' ').next().unwrap_or_default()
    }
}

pub fn post(op: &'static str, path: &str, body: Value) -> Step {
    Step::new(op, path, Some(body))
}

pub fn get(path: &str) -> Step {
    Step::new("GET", path, None)
}

fn all_steps() -> Vec<Step> {
    let mut all = boards::steps();
    all.extend(run_api_config::steps());
    all.extend(agents::steps());
    all.extend(controller::steps());
    all.extend(observability::steps());
    all.extend(runs::steps());
    all.extend(webfactory::steps());
    all.extend(workflows::steps());
    all
}

pub(super) fn created_body(method: &str, path: &str) -> Option<Value> {
    run_api_config::steps().into_iter().find_map(|step| {
        (step.method() == method && step.path == path && step.status == [201])
            .then_some(step.body).flatten()
    })
}

pub fn body(method: &str, path: &str) -> Option<Value> {
    let path = crate::normalize(path);
    all_steps().into_iter().find_map(|step| {
        let (step_method, step_path) = step.op.split_once(' ')?;
        if step_method != method || crate::normalize(step_path) != path {
            return None;
        }
        step.body.filter(|_| step.body_kind == BodyKind::Json)
    })
}

pub fn no_body(method: &str, path: &str) -> bool {
    let path = crate::normalize(path);
    if (method, path.as_str()) == ("POST", "/api/v1/runs/*/pull_request/close") {
        return true;
    }
    all_steps().into_iter().any(|step| {
        let Some((step_method, step_path)) = step.op.split_once(' ') else {
            return false;
        };
        step_method == method
            && crate::normalize(step_path) == path
            && step.body_kind == BodyKind::None
    })
}

pub fn empty_json(method: &str, path: &str) -> bool {
    let path = crate::normalize(path);
    all_steps().into_iter().any(|step| {
        let Some((step_method, step_path)) = step.op.split_once(' ') else {
            return false;
        };
        step_method == method
            && crate::normalize(step_path) == path
            && step.body_kind == BodyKind::EmptyJson
    })
}

fn fill(text: &str, vars: &HashMap<String, String>) -> String {
    vars.iter().fold(text.to_owned(), |text, (name, value)| {
        text.replace(&format!("\"<{name}>\""), value)
            .replace(&format!("{{{name}}}"), value)
    })
}

pub async fn run(
    stack: &Stack,
    member: &Caller,
    vars: &mut HashMap<String, String>,
    steps: Vec<Step>,
) -> Vec<String> {
    let local = Caller::local();
    let mut failures = Vec::new();
    for step in steps {
        let who = if step.local { &local } else { member };
        let path = fill(&step.path, vars);
        let label = format!("{} {path}", step.method());
        let body = match step.body.as_ref() {
            Some(body) => match serde_json::from_str::<Value>(&fill(&body.to_string(), vars)) {
                Ok(body) => Some(body),
                Err(error) => {
                    failures.push(format!("{label}: invalid filled body: {error}"));
                    continue;
                }
            },
            None => None,
        };
        let headers: Vec<(&str, String)> = step
            .headers
            .iter()
            .map(|(name, value)| (*name, fill(value, vars)))
            .collect();
        let extra: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let sent = stack.send(
            who,
            step.method(),
            &path,
            body.as_ref().map(|body| body.to_string().into_bytes()),
            "application/json",
            &extra,
        );
        let call = match sent.await {
            Ok(call) => call,
            Err(error) => {
                failures.push(format!("{label}: {error}"));
                continue;
            }
        };
        if step.status.as_slice() != [call.status] || matches!(call.status, 401 | 403 | 405) {
            failures.push(format!(
                "{label}: expected {:?}, got {} {}",
                step.status, call.status, call.text
            ));
            continue;
        }
        if call.status >= 400 && step.has.is_empty() && step.text.is_empty() {
            failures.push(format!("{label}: negative step has no payload expectation"));
            continue;
        }
        let mut valid = true;
        for (name, pointer) in &step.save {
            match call.json.pointer(pointer) {
                Some(Value::String(text)) => {
                    vars.insert((*name).to_owned(), text.clone());
                }
                Some(other) => {
                    vars.insert((*name).to_owned(), other.to_string());
                }
                None => {
                    failures.push(format!("{label}: no {pointer} in {}", call.text));
                    valid = false;
                }
            }
        }
        for (pointer, want) in &step.has {
            let want = fill(&want.to_string(), vars);
            let want = match serde_json::from_str(&want) {
                Ok(want) => want,
                Err(error) => {
                    failures.push(format!(
                        "{label}: invalid filled {pointer} expectation: {error}"
                    ));
                    valid = false;
                    continue;
                }
            };
            if call.json.pointer(pointer) != Some(&want) {
                failures.push(format!(
                    "{label}: {pointer} is {} not {want}",
                    call.json.pointer(pointer).unwrap_or(&Value::Null)
                ));
                valid = false;
            }
        }
        for (_, want) in &step.text {
            if !call.text.contains(want) {
                failures.push(format!(
                    "{label}: response text does not contain {want:?}: {}",
                    call.text
                ));
                valid = false;
            }
        }
        for (read_path, pointer, want) in &step.read {
            let read_path = fill(read_path, vars);
            let want = fill(&want.to_string(), vars);
            let want = match serde_json::from_str(&want) {
                Ok(want) => want,
                Err(error) => {
                    failures.push(format!("{label}: invalid filled read expectation: {error}"));
                    valid = false;
                    continue;
                }
            };
            match stack.get(who, &read_path).await {
                Ok(read)
                    if read.status == 200
                        && read.json.pointer(pointer) == Some(&want) =>
                {
                    read.confirm()
                }
                Ok(read) => {
                    failures.push(format!(
                        "{label}: read-back {read_path} {pointer} is {} not {want} ({})",
                        read.json.pointer(pointer).unwrap_or(&Value::Null),
                        read.text
                    ));
                    valid = false;
                }
                Err(error) => {
                    failures.push(format!("{label}: read-back {read_path}: {error}"));
                    valid = false;
                }
            }
        }
        if valid && (200..300).contains(&call.status) {
            call.confirm();
        }
    }
    failures
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn write_flows_return_real_bodies_and_read_back() -> anyhow::Result<()> {
    let stack = Stack::start_with(vec![
        (
            "SCARLETT_VECTOR_STORE_NAME".to_owned(),
            "flow-vectors".to_owned(),
        ),
        (
            "SCARLETT_VECTOR_SCHEMA".to_owned(),
            "flow_vectors".to_owned(),
        ),
    ])
    .await?;
    let mine = stack.project("flows-owner").await?;
    let member = Caller::project(mine);
    let mut vars = HashMap::new();
    vars.insert(
        "provider_url".to_owned(),
        stack.provider().base().to_owned(),
    );
    let failures = run(&stack, &member, &mut vars, all_steps()).await;
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[test]
fn every_flow_step_pins_one_exact_status() {
    let loose: Vec<String> = all_steps()
        .iter()
        .filter(|step| step.status.len() != 1)
        .map(|step| format!("{} {} {:?}", step.method(), step.path, step.status))
        .collect();
    assert!(
        loose.is_empty(),
        "{} flow steps accept a status range:\n{}",
        loose.len(),
        loose.join("\n")
    );
    let hiding: Vec<String> = all_steps()
        .iter()
        .filter(|step| {
            step.status.iter().any(|status| *status >= 400)
                && step.has.is_empty()
                && step.text.is_empty()
        })
        .map(|step| format!("{} {}", step.method(), step.path))
        .collect();
    assert!(
        hiding.is_empty(),
        "{} negative flow steps lack an error response assertion:\n{}",
        hiding.len(),
        hiding.join("\n")
    );
}
