//! Replays `parity/session_access.json`, captured from `routes/session-access.js` under node 20
//! (`/tmp/access-capture/capture.mjs`): the access guard's outcome, the host calls it made in order,
//! the memory request-context binding, and the pure visibility, read and model-switch helpers.
//!
//! A guard scenario matches when the decision (or rejection), the host call sequence, the request
//! context and the active-runs body equal the capture. A pure scenario matches when its boolean does.

use std::cell::RefCell;
use std::error::Error;
use std::path::PathBuf;

use factory_live_sessions::session_access::{
    AccessHost, Gate, SessionRow, Viewer, can_read_session_resource, can_switch_session_model,
    can_view_source_control_session, filter_active_runs, guard,
};
use factory_live_sessions::session_access_paths::Request;
use factory_live_sessions::session_sandbox_start::HostError;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

/// The host the capture ran with, read from a scenario's `input`. Every host call is logged the way
/// the capture logged it, so the sequence can be compared.
struct Fake {
    input: Value,
    calls: RefCell<Vec<String>>,
}

impl Fake {
    fn new(input: Value) -> Self {
        Self {
            input,
            calls: RefCell::new(Vec::new()),
        }
    }

    fn log(&self, call: String) {
        self.calls.borrow_mut().push(call);
    }
}

fn row_from(value: &Value) -> Option<SessionRow> {
    Some(SessionRow {
        org_id: value.get("orgId")?.as_str()?.to_owned(),
        user_id: value.get("userId")?.as_str()?.to_owned(),
        visibility: value
            .get("visibility")
            .and_then(Value::as_str)
            .unwrap_or("org")
            .to_owned(),
    })
}

fn viewer_from(value: &Value) -> Option<Viewer> {
    Some(Viewer {
        user_id: value.get("userId")?.as_str()?.to_owned(),
        org_id: value.get("orgId")?.as_str()?.to_owned(),
    })
}

impl AccessHost for Fake {
    fn auth_enabled(&self) -> bool {
        self.input["authEnabled"].as_bool().unwrap_or(false)
    }

    fn ensure_user(&self) -> Result<(), HostError> {
        self.log("ensureUser".to_owned());
        Ok(())
    }

    fn tenant(&self) -> Option<Viewer> {
        self.log("tenant".to_owned());
        viewer_from(&self.input["viewer"])
    }

    fn is_organization_admin(&self, org_id: &str) -> Result<bool, HostError> {
        self.log(format!("isOrganizationAdmin:{org_id}"));
        Ok(self.input["admin"].as_bool().unwrap_or(false))
    }

    fn session_row(&self, session_id: &str) -> Result<Option<SessionRow>, HostError> {
        self.log(format!("sessions.get:{session_id}"));
        Ok(row_from(&self.input["sessions"][session_id]))
    }

    fn project_in_org(&self, org_id: &str, project_id: &str) -> Result<bool, HostError> {
        self.log(format!("projects.get:{org_id}:{project_id}"));
        if self.input["throwProject"].as_str() == Some(project_id) {
            return Err(HostError("project store down".to_owned()));
        }
        Ok(self.input["projects"][project_id].as_str() == Some(org_id))
    }

    fn controller_available(&self) -> bool {
        self.input["controller"].as_bool().unwrap_or(false)
    }

    fn live_resource_id(&self, session_id: &str) -> Result<Option<String>, HostError> {
        self.log(format!("controller.getSession:{session_id}"));
        Ok(self.input["live"][session_id]["resourceId"]
            .as_str()
            .map(str::to_owned))
    }

    fn thread_resource_id(&self, thread_id: &str) -> Result<Option<String>, HostError> {
        self.log(format!("controller.queryThreadById:{thread_id}"));
        Ok(self.input["threads"][thread_id].as_str().map(str::to_owned))
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field {key}").into())
}

fn query_pairs(input: &Value) -> Vec<(String, String)> {
    input["query"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .collect()
}

/// The response the capture's `next()` produced: the runs list, or the base body when none is set.
fn next_body(input: &Value) -> Value {
    match input["runs"].as_array() {
        Some(runs) => json!({ "runs": runs }),
        None => {
            let mut body = json!({ "runs": [] });
            if let (Some(map), Some(extra)) = (body.as_object_mut(), input["nextBody"].as_object())
            {
                map.extend(extra.clone());
            }
            body
        }
    }
}

fn replay_guard(scenario: &Value) -> TestResult {
    let input = &scenario["input"];
    let fake = Fake::new(input.clone());
    let query = query_pairs(input);
    let request = Request {
        method: str_field(input, "method")?,
        path: str_field(input, "path")?,
        query: &query,
        body: input.get("body").filter(|body| !body.is_null()),
    };
    let gate = guard(&fake, &request)?;
    let (outcome, context) = match gate {
        Gate::Reject { status, error } => (
            json!({ "kind": "response", "status": status, "body": { "error": error } }),
            Vec::new(),
        ),
        Gate::Next {
            resource_context,
            filter_active_runs: filter,
        } => {
            fake.log("next".to_owned());
            let mut body = next_body(input);
            if filter {
                let viewer = viewer_from(&input["viewer"]).ok_or("active runs need a viewer")?;
                if let Some(filtered) = filter_active_runs(&fake, &viewer, true, &body).body {
                    body = filtered;
                }
            }
            let context: Vec<Value> = resource_context
                .map(|value| json!(["mastra__resourceId", value]))
                .into_iter()
                .collect();
            (json!({ "kind": "next", "body": body }), context)
        }
    };
    expect_eq("outcome", &outcome, &scenario["outcome"])?;
    expect_eq(
        "calls",
        &json!(fake.calls.borrow().clone()),
        &scenario["calls"],
    )?;
    expect_eq(
        "requestContext",
        &json!(context),
        &scenario["requestContext"],
    )
}

fn replay_pure(scenario: &Value) -> TestResult {
    let session = row_from(&scenario["session"]).ok_or("pure case needs a session")?;
    let viewer = viewer_from(&scenario["viewer"]).ok_or("pure case needs a viewer")?;
    let actual = match str_field(scenario, "fn")? {
        "canViewSourceControlSession" => can_view_source_control_session(&session, &viewer),
        "canReadSessionResource" => {
            can_read_session_resource(&session, str_field(scenario, "resourceId")?, &viewer)
        }
        other => return Err(format!("unknown pure helper {other}").into()),
    };
    expect_eq("result", &json!(actual), &scenario["result"])
}

fn replay_switch(scenario: &Value) -> TestResult {
    let session = row_from(&scenario["session"]).ok_or("switch case needs a session")?;
    let viewer = viewer_from(&scenario["viewer"]).ok_or("switch case needs a viewer")?;
    let fake = Fake::new(json!({ "admin": scenario["admin"] }));
    let actual = can_switch_session_model(&fake, &session, &viewer)?;
    expect_eq("result", &json!(actual), &scenario["result"])?;
    expect_eq(
        "calls",
        &json!(fake.calls.borrow().clone()),
        &scenario["calls"],
    )
}

fn expect_eq(what: &str, actual: &Value, expected: &Value) -> TestResult {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{what}: got {actual}, captured {expected}").into())
    }
}

fn replay(scenario: &Value) -> TestResult {
    match str_field(scenario, "kind")? {
        "guard" => replay_guard(scenario),
        "pure" => replay_pure(scenario),
        "switch" => replay_switch(scenario),
        other => Err(format!("unknown scenario kind {other}").into()),
    }
}

#[test]
fn session_access_matches_capture() -> TestResult {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("parity/session_access.json");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let scenarios = doc["scenarios"]
        .as_array()
        .ok_or("scenarios must be an array")?;
    if scenarios.is_empty() {
        return Err("capture has no scenarios".into());
    }
    for scenario in scenarios {
        let name = scenario["name"].as_str().unwrap_or("?");
        if let Err(error) = replay(scenario) {
            return Err(format!("{name}: {error}").into());
        }
    }
    Ok(())
}
