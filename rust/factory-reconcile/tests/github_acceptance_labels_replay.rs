//! Replays `fixtures/github_acceptance_labels_capture.json` (captured from the installed JS by
//! `tests/capture_github_acceptance_labels.mjs`) against the ports in `github_acceptance_labels`.
//!
//! Each row drives the source-control, GitHub label and console boundaries from the fixture's
//! `source`, `github` and `item`, then compares the ordered call journal (with the exact scope the
//! original passed), every `console.warn` line, and — for `resolveRepository` — the resolved target
//! or thrown error, exactly. `reconcileGithubAcceptanceLabels` is void, so its outcome is the call
//! journal plus the warnings.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use factory_github::js::json_number;
use factory_reconcile::card::Card;
use factory_reconcile::github_acceptance_labels::{
    AcceptanceConnection, AcceptanceInstallation, AcceptanceLabelConsole, AcceptanceLabelsInput,
    AcceptanceLink, AcceptanceRepository, AcceptanceSourceControl, GithubAcceptanceError,
    GithubAcceptanceLabelWriter, reconcile_github_acceptance_labels, resolve_repository,
};
use factory_reconcile::platform_error::JavaScriptOptionalNumber;
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/github_acceptance_labels_capture.json");

type TestResult = Result<(), String>;

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn take(log: &Mutex<Vec<Value>>) -> Vec<Value> {
    std::mem::take(&mut *lock(log))
}

/// JS has a single number type, and `JSON.stringify` drops `-0` and `.0`; map every number to f64
/// so raw `1.0`/`-0` text compares equal to the JS-serialized `1`/`0`.
fn js_value(value: &Value) -> Value {
    match value {
        Value::Number(number) => number.as_f64().map_or(Value::Null, |float| json!(float)),
        Value::Array(items) => Value::Array(items.iter().map(js_value).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), js_value(item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn assert_js_eq(actual: &Value, expected: &Value, label: &str) {
    assert_eq!(js_value(actual), js_value(expected), "{label}");
}

fn str_at<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("fixture field `{key}` is not a string"))
}

fn object_at(value: &Value, key: &str) -> Result<Map<String, Value>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(_) => Err(format!("fixture field `{key}` is not an object")),
    }
}

fn card_from(value: &Value) -> Result<Card, String> {
    let external_source = match value.get("externalSource") {
        None | Some(Value::Null) => None,
        Some(source) => Some(source.clone()),
    };
    Ok(Card {
        id: str_at(value, "id")?.to_owned(),
        factory_project_id: str_at(value, "factoryProjectId")?.to_owned(),
        external_source,
        metadata: object_at(value, "metadata")?,
        work_item_metadata: match value.get("workItem") {
            Some(item) => object_at(item, "metadata")?,
            None => Map::new(),
        },
        stages: Vec::new(),
        board: None,
    })
}

/// A fixture error entry `{status?, message}` as the reconcile sees it.
fn error_from(entry: &Value) -> GithubAcceptanceError {
    let status = match entry.get("status") {
        Some(value @ Value::Number(_)) => {
            JavaScriptOptionalNumber::Number(value.as_f64().unwrap_or(f64::NAN))
        }
        _ => JavaScriptOptionalNumber::Undefined,
    };
    GithubAcceptanceError {
        status,
        message: entry
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_default(),
    }
}

fn status_json(status: &JavaScriptOptionalNumber) -> Value {
    match status {
        JavaScriptOptionalNumber::Number(value) => json_number(*value),
        _ => Value::Null,
    }
}

fn str_field(row: &Value, key: &str) -> Result<String, GithubAcceptanceError> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| GithubAcceptanceError {
            status: JavaScriptOptionalNumber::Undefined,
            message: format!("fixture row field `{key}` is not a string"),
        })
}

/// The source-control boundary, driven by the fixture's `source` and sharing the call journal.
struct SourceControlFake {
    log: Arc<Mutex<Vec<Value>>>,
    source: Value,
}

impl SourceControlFake {
    fn error(&self, key: &str) -> Option<GithubAcceptanceError> {
        self.source
            .get("errors")
            .and_then(|errors| errors.get(key))
            .map(error_from)
    }
}

#[async_trait]
impl AcceptanceSourceControl for SourceControlFake {
    async fn list_connections(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Vec<AcceptanceConnection>, GithubAcceptanceError> {
        lock(&self.log).push(json!({
            "op": "connections.list",
            "args": {"orgId": org_id, "factoryProjectId": factory_project_id},
        }));
        if let Some(error) = self.error("connections.list") {
            return Err(error);
        }
        let mut out = Vec::new();
        if let Some(rows) = self.source.get("connections").and_then(Value::as_array) {
            for row in rows {
                out.push(AcceptanceConnection {
                    id: str_field(row, "id")?,
                    installation_id: str_field(row, "installationId")?,
                });
            }
        }
        Ok(out)
    }

    async fn get_installation(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<AcceptanceInstallation>, GithubAcceptanceError> {
        lock(&self.log).push(json!({
            "op": "installations.get",
            "args": {"orgId": org_id, "id": id},
        }));
        if let Some(error) = self.error(&format!("installations.get:{id}")) {
            return Err(error);
        }
        match self
            .source
            .get("installations")
            .and_then(|rows| rows.get(id))
        {
            None | Some(Value::Null) => Ok(None),
            Some(row) => Ok(Some(AcceptanceInstallation {
                external_id: str_field(row, "externalId")?,
            })),
        }
    }

    async fn list_project_repositories(
        &self,
        org_id: &str,
        connection_id: &str,
    ) -> Result<Vec<AcceptanceLink>, GithubAcceptanceError> {
        lock(&self.log).push(json!({
            "op": "projectRepositories.list",
            "args": {"orgId": org_id, "connectionId": connection_id},
        }));
        if let Some(error) = self.error(&format!("projectRepositories.list:{connection_id}")) {
            return Err(error);
        }
        let mut out = Vec::new();
        if let Some(rows) = self
            .source
            .get("links")
            .and_then(|links| links.get(connection_id))
            .and_then(Value::as_array)
        {
            for row in rows {
                out.push(AcceptanceLink {
                    repository_id: str_field(row, "repositoryId")?,
                });
            }
        }
        Ok(out)
    }

    async fn get_repository(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<AcceptanceRepository>, GithubAcceptanceError> {
        lock(&self.log).push(json!({
            "op": "repositories.get",
            "args": {"orgId": org_id, "id": id},
        }));
        if let Some(error) = self.error(&format!("repositories.get:{id}")) {
            return Err(error);
        }
        match self
            .source
            .get("repositories")
            .and_then(|rows| rows.get(id))
        {
            None | Some(Value::Null) => Ok(None),
            Some(row) => Ok(Some(AcceptanceRepository {
                external_id: str_field(row, "externalId")?,
                slug: str_field(row, "slug")?,
            })),
        }
    }
}

/// The GitHub label boundary: the single write, failing per the fixture's `github.removeLabel`.
struct GithubFake {
    log: Arc<Mutex<Vec<Value>>>,
    remove_label: Option<GithubAcceptanceError>,
}

#[async_trait]
impl GithubAcceptanceLabelWriter for GithubFake {
    async fn remove_issue_label(
        &self,
        installation_id: f64,
        repo_full_name: &str,
        issue_number: f64,
        label: &str,
    ) -> Result<(), GithubAcceptanceError> {
        lock(&self.log).push(json!({
            "op": "removeIssueLabel",
            "args": [json_number(installation_id), repo_full_name, json_number(issue_number), label],
        }));
        match &self.remove_label {
            None => Ok(()),
            Some(error) => Err(error.clone()),
        }
    }
}

/// The Node `console`, recording each `console.warn(message, error)` the original writes.
struct ConsoleFake {
    warns: Mutex<Vec<Value>>,
}

impl AcceptanceLabelConsole for ConsoleFake {
    fn warn(&self, message: &str, error: &GithubAcceptanceError) {
        lock(&self.warns).push(json!({
            "message": message,
            "error": {
                "status": status_json(&error.status),
                "message": &error.message,
            },
        }));
    }
}

fn github_remove_label(github: &Value) -> Option<GithubAcceptanceError> {
    let config = github.get("removeLabel")?;
    if config.get("ok").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    Some(error_from(config))
}

async fn replay(scenario: &Value) -> TestResult {
    let name = str_at(scenario, "name")?;
    let function = str_at(scenario, "fn")?;
    let input = scenario
        .get("input")
        .ok_or_else(|| format!("{name}: fixture has no input"))?;
    let source = scenario
        .get("source")
        .ok_or_else(|| format!("{name}: fixture has no source"))?;
    let github = scenario
        .get("github")
        .ok_or_else(|| format!("{name}: fixture has no github"))?;

    let log = Arc::new(Mutex::new(Vec::new()));
    let source_fake = SourceControlFake {
        log: Arc::clone(&log),
        source: source.clone(),
    };
    let github_fake = GithubFake {
        log: Arc::clone(&log),
        remove_label: github_remove_label(github),
    };

    let expected_calls = scenario
        .get("calls")
        .ok_or_else(|| format!("{name}: fixture has no calls"))?;
    let expected_warns = scenario
        .get("warns")
        .ok_or_else(|| format!("{name}: fixture has no warns"))?;
    let expected_result = scenario.get("result").unwrap_or(&Value::Null);
    let expected_error = scenario.get("error").unwrap_or(&Value::Null);

    match function {
        "resolveRepository" => {
            let org_id = str_at(input, "orgId")?;
            let factory_project_id = str_at(input, "factoryProjectId")?;
            let external_repository_id = input
                .get("externalRepositoryId")
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("{name}: externalRepositoryId is not a number"))?;
            let (result, error) = match resolve_repository(
                &source_fake,
                org_id,
                factory_project_id,
                external_repository_id,
            )
            .await
            {
                Ok(Some(target)) => (
                    json!({
                        "installationId": json_number(target.installation_id),
                        "slug": target.slug,
                    }),
                    Value::Null,
                ),
                Ok(None) => (Value::Null, Value::Null),
                Err(thrown) => (
                    Value::Null,
                    json!({"status": status_json(&thrown.status), "message": &thrown.message}),
                ),
            };
            assert_js_eq(
                &Value::Array(take(&log)),
                expected_calls,
                &format!("{name} calls"),
            );
            assert_js_eq(
                &Value::Array(vec![]),
                expected_warns,
                &format!("{name} warns"),
            );
            assert_js_eq(&result, expected_result, &format!("{name} result"));
            assert_js_eq(&error, expected_error, &format!("{name} error"));
        }
        "reconcileGithubAcceptanceLabels" => {
            let org_id = str_at(input, "orgId")?;
            let factory_project_id = str_at(input, "factoryProjectId")?;
            let item = input
                .get("item")
                .ok_or_else(|| format!("{name}: fixture has no item"))?;
            let card = card_from(item)?;
            let console_fake = ConsoleFake {
                warns: Mutex::new(Vec::new()),
            };
            reconcile_github_acceptance_labels(
                &github_fake,
                &source_fake,
                &console_fake,
                AcceptanceLabelsInput {
                    org_id,
                    factory_project_id,
                    item: &card,
                },
            )
            .await;
            assert_js_eq(
                &Value::Array(take(&log)),
                expected_calls,
                &format!("{name} calls"),
            );
            assert_js_eq(
                &Value::Array(take(&console_fake.warns)),
                expected_warns,
                &format!("{name} warns"),
            );
            assert_js_eq(&Value::Null, expected_result, &format!("{name} result"));
            assert_js_eq(&Value::Null, expected_error, &format!("{name} error"));
        }
        other => return Err(format!("{name}: unknown fn {other}")),
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn github_acceptance_labels_replay_matches_captured_js() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    let scenarios = fixture.as_array().ok_or("fixture is not an array")?;
    if scenarios.is_empty() {
        return Err("fixture has no scenarios".to_owned());
    }
    for scenario in scenarios {
        replay(scenario).await?;
    }
    Ok(())
}
