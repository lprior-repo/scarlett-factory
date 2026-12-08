//! Replays `parity/project_routes.json`, captured from `@mastra/factory` `ProjectRoutes`
//! (`routes/projects.js`, node 20, `/tmp/project-capture/capture.mjs`) with fake stores,
//! integrations and a fake schedule runner.
//!
//! The fake host records every call in the fixture's format and each `console.warn` as
//! `message|detail`, with `undefined` when the warning carried no error. Scenarios run in
//! fixture order on one `ProjectRoutes`, because the JS warn-once flag persists across them.

use std::cell::RefCell;
use std::error::Error;
use std::path::PathBuf;

use factory_live_sessions::project_routes::{
    CreateInput, Project, ProjectHost, ProjectRoutes, Response, ScheduleError, Tenant,
};
use factory_live_sessions::session_sandbox_start::HostError;
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const PROJECT_ID: &str = "33333333-3333-4333-8333-333333333333";

/// The fixture's `given`, read by the fake host.
struct Fake<'a> {
    given: &'a Value,
    calls: RefCell<Vec<String>>,
    warnings: RefCell<Vec<String>>,
}

fn load() -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join("project_routes.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn ids(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| str_field(row, "id").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

impl Fake<'_> {
    fn log(&self, call: String) {
        self.calls.borrow_mut().push(call);
    }

    fn connections_for(&self, integration: &str, project_id: &str) -> Vec<String> {
        let rows = self.given["connections"][integration].as_array();
        rows.into_iter()
            .flatten()
            .filter(|row| str_field(row, "factoryProjectId") == project_id)
            .map(|row| str_field(row, "id").to_owned())
            .collect()
    }
}

fn input_json(input: &CreateInput) -> Value {
    let mut object = Map::new();
    object.insert("name".into(), json!(input.name));
    object.insert("description".into(), json!(input.description));
    if let Some(model) = &input.default_model_id {
        object.insert("defaultModelId".into(), json!(model));
    }
    if let Some(scope) = &input.model_scope {
        object.insert("modelScope".into(), json!(scope));
    }
    Value::Object(object)
}

impl ProjectHost for Fake<'_> {
    fn project_count(&self, org_id: &str) -> Result<usize, HostError> {
        self.log(format!("projects.list:{org_id}"));
        Ok(self.given["existingCount"].as_u64().unwrap_or(0) as usize)
    }

    fn create_project(
        &self,
        org_id: &str,
        user_id: &str,
        input: &CreateInput,
    ) -> Result<Project, HostError> {
        let input = input_json(input);
        let call = json!({ "orgId": org_id, "userId": user_id, "input": input });
        self.log(format!("projects.create:{call}"));
        if let Some(message) = self.given["createError"].as_str() {
            return Err(HostError(message.to_owned()));
        }
        let value = json!({
            "id": PROJECT_ID,
            "orgId": org_id,
            "name": input["name"],
            "description": input["description"],
        });
        Ok(Project {
            id: PROJECT_ID.to_owned(),
            value,
        })
    }

    fn has_boards(&self) -> bool {
        true
    }

    fn seed_boards(&self, org_id: &str, project_id: &str) -> Result<(), HostError> {
        self.log(format!("boards.seedNewProject:{org_id}:{project_id}"));
        match self.given["seedError"].as_str() {
            Some(message) => Err(HostError(message.to_owned())),
            None => Ok(()),
        }
    }

    fn warn(&self, message: &str, error: Option<&str>) {
        let detail = error.unwrap_or("undefined");
        self.warnings
            .borrow_mut()
            .push(format!("{message}|{detail}"));
    }

    fn project_exists(&self, org_id: &str, id: &str) -> Result<bool, HostError> {
        self.log(format!("projects.get:{org_id}:{id}"));
        Ok(self.given["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|p| str_field(p, "id") == id && str_field(p, "orgId") == org_id))
    }

    fn integration_ids(&self) -> Vec<String> {
        ids_of_strings(&self.given["integrations"])
    }

    fn connection_ids(
        &self,
        integration: &str,
        _org_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, HostError> {
        self.log(format!("connections.list:{integration}:{project_id}"));
        Ok(self.connections_for(integration, project_id))
    }

    fn project_repository_ids(
        &self,
        integration: &str,
        connection_id: &str,
    ) -> Result<Vec<String>, HostError> {
        self.log(format!(
            "projectRepositories.list:{integration}:{connection_id}"
        ));
        Ok(ids(self.given["repos"].get(connection_id)))
    }

    fn has_sessions(
        &self,
        integration: &str,
        project_repository_id: &str,
    ) -> Result<bool, HostError> {
        self.log(format!(
            "sessions.listByProjectRepository:{integration}:{project_repository_id}"
        ));
        Ok(!ids(self.given["sessionsByRepo"].get(project_repository_id)).is_empty())
    }

    fn has_session_retirement(&self) -> bool {
        self.given["retirement"].as_bool().unwrap_or(false)
    }

    fn retire_sessions(
        &self,
        _integration: &str,
        org_id: &str,
        project_repository_id: &str,
    ) -> Result<(), HostError> {
        self.log(format!("retire:{project_repository_id}:{org_id}"));
        Ok(())
    }

    fn delete_connection(
        &self,
        integration: &str,
        _org_id: &str,
        connection_id: &str,
    ) -> Result<(), HostError> {
        self.log(format!("connections.delete:{integration}:{connection_id}"));
        Ok(())
    }

    fn intake_present(&self) -> Result<bool, HostError> {
        Ok(true)
    }

    fn delete_project(&self, org_id: &str, id: &str, release: bool) -> Result<(), HostError> {
        self.log(format!("projects.delete:{org_id}:{id}:release={release}"));
        match self.given["projectDeleteError"].as_str() {
            Some(message) => Err(HostError(message.to_owned())),
            None => Ok(()),
        }
    }

    fn schedule_available(&self) -> bool {
        self.given["schedule"]["available"]
            .as_bool()
            .unwrap_or(false)
    }

    fn delete_schedule(&self, schedule_id: &str) -> Result<(), ScheduleError> {
        self.log(format!("schedules.delete:{schedule_id}"));
        match self.given["schedule"]["kind"].as_str() {
            None => Ok(()),
            Some("failure") => Err(ScheduleError::Other(HostError("cron down".to_owned()))),
            Some("plain-not-found") => Err(ScheduleError::Other(HostError("gone".to_owned()))),
            Some("mastra-not-found") => Err(ScheduleError::NotFound),
            Some(other) => Err(ScheduleError::Other(HostError(format!(
                "unknown kind {other}"
            )))),
        }
    }
}

fn ids_of_strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn tenant_of(value: &Value) -> Tenant {
    if value.is_null() {
        return Tenant::Anonymous;
    }
    match value["orgId"].as_str() {
        None => Tenant::NoOrganization,
        Some(org) => Tenant::Member {
            org_id: org.to_owned(),
            user_id: str_field(value, "userId").to_owned(),
        },
    }
}

/// A `malformed` or absent body parses to nothing, which the route rejects with `invalid_project`.
fn body_of(given: &Value) -> Option<Value> {
    match &given["body"] {
        Value::Null => None,
        Value::String(text) if text == "malformed" => None,
        other => Some(other.clone()),
    }
}

fn run(routes: &mut ProjectRoutes, fake: &Fake<'_>, given: &Value) -> Result<Response, HostError> {
    let tenant = tenant_of(&given["tenant"]);
    match given["method"].as_str() {
        Some("POST") => routes.create(fake, &tenant, body_of(given).as_ref()),
        _ => routes.delete(fake, &tenant, given["pathId"].as_str()),
    }
}

fn check_scenario(routes: &mut ProjectRoutes, scenario: &Value) -> TestResult {
    let name = str_field(scenario, "name");
    let given = &scenario["given"];
    let fake = Fake {
        given,
        calls: RefCell::new(Vec::new()),
        warnings: RefCell::new(Vec::new()),
    };
    let result = run(routes, &fake, given);
    assert_eq!(
        *fake.calls.borrow(),
        ids_of_strings(&scenario["calls"]),
        "{name}: calls"
    );
    let warnings = ids_of_strings(&scenario["warnings"]);
    assert_eq!(*fake.warnings.borrow(), warnings, "{name}: warnings");
    match (&scenario["status"], result) {
        (Value::String(status), Err(error)) if status == "throws" => {
            assert_eq!(scenario["body"], json!(error.0), "{name}: thrown message");
        }
        (Value::Number(status), Ok(response)) => {
            assert_eq!(
                response.status as u64,
                status.as_u64().unwrap_or(0),
                "{name}: status"
            );
            let expected_body = scenario["body"].clone();
            let expected_body = (!expected_body.is_null()).then_some(expected_body);
            assert_eq!(response.body, expected_body, "{name}: body");
        }
        (expected, actual) => {
            return Err(format!("{name}: expected {expected}, got {actual:?}").into());
        }
    }
    Ok(())
}

#[test]
fn replays_every_project_route_scenario() -> TestResult {
    let fixture = load()?;
    let mut routes = ProjectRoutes::new();
    for scenario in fixture["scenarios"].as_array().into_iter().flatten() {
        check_scenario(&mut routes, scenario)?;
    }
    Ok(())
}
