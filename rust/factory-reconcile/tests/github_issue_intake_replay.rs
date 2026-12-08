//! Replays the `github/issue-intake.js` scenarios captured from the installed JS (see
//! `rust/MAP.md`) against the ported helpers, with fake GitHub intake selection,
//! project-repository links and repository slugs. Every result, error and call log is
//! compared exactly.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use factory_reconcile::github_issue_intake::{
    ExternalRepositoryKey, GithubIntakeSelection, LinkedTarget, ProjectRepositoryLinks,
    RepositorySlugs, SEED_GITHUB_ISSUE_SOURCES_MIGRATION, github_issue_intake_selected,
    linked_github_project_repository_ids, linked_github_slugs_by_org,
};
use factory_reconcile::intake_discovery::IntakeSelection;
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/github_issue_intake_capture.json");

struct Harness {
    scenario: Value,
    log: Mutex<Vec<Value>>,
}

#[derive(Clone)]
struct Handle(Arc<Harness>);

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Harness {
    fn push(&self, entry: Value) {
        lock(&self.log).push(entry);
    }

    /// A failure the fixture records under `key`, if any.
    fn check(&self, key: &str) -> Result<(), String> {
        match self.scenario.get(key) {
            None | Some(Value::Null) => Ok(()),
            Some(value) => Err(error_text(value)),
        }
    }

    fn array(&self, key: &str) -> Result<&Vec<Value>, String> {
        self.scenario
            .get(key)
            .and_then(Value::as_array)
            .ok_or_else(|| format!("scenario input has no `{key}` array"))
    }
}

fn str_at<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("fixture field `{key}` is not a string"))
}

fn strings_at(value: &Value, key: &str) -> Result<Option<Vec<String>>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("fixture `{key}` holds a non-string"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err(format!("fixture field `{key}` is not an array")),
    }
}

fn error_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other
            .get("raw")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    }
}

/// The installed `IntakeStorage` default for a requested integration with no entry.
fn default_github_selection() -> Value {
    json!({"enabled": false, "sourceIds": null})
}

fn selection_from(value: &Value) -> Result<IntakeSelection, String> {
    Ok(IntakeSelection {
        enabled: value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        source_ids: strings_at(value, "sourceIds")?,
    })
}

fn target_from(value: &Value) -> Result<LinkedTarget, String> {
    let project_repository = value
        .get("projectRepository")
        .ok_or_else(|| "fixture target has no `projectRepository`".to_owned())?;
    Ok(LinkedTarget {
        org_id: str_at(value, "orgId")?.to_owned(),
        project_repository_id: str_at(project_repository, "id")?.to_owned(),
        repository_id: str_at(project_repository, "repositoryId")?.to_owned(),
    })
}

#[async_trait]
impl GithubIntakeSelection for Handle {
    async fn github_selection(&self, org_id: &str) -> Result<Option<IntakeSelection>, String> {
        self.0.push(json!({
            "op": "getConfig",
            "orgId": org_id,
            "integrationIds": ["github"],
        }));
        let intake = self
            .0
            .scenario
            .get("intake")
            .ok_or_else(|| "scenario input has no `intake`".to_owned())?;
        if let Some(error) = intake.get("error") {
            return Err(error_text(error));
        }
        let config = intake
            .get("saved")
            .and_then(Value::as_object)
            .and_then(|saved| saved.get(org_id))
            .and_then(Value::as_object);
        let entry = config.and_then(|org| org.get("github"));
        let selection = match intake.get("mode").and_then(Value::as_str) {
            Some("raw") => entry.map(selection_from).transpose()?,
            // The installed IntakeStorage fills `{enabled: false, sourceIds: null}` for a
            // requested integration with no entry; `??` treats null as absent, and both
            // reduce to the disabled default.
            _ => Some(selection_from(
                entry.unwrap_or(&default_github_selection()),
            )?),
        };
        Ok(selection)
    }
}

#[async_trait]
impl ProjectRepositoryLinks for Handle {
    async fn list_configured_external_keys(&self) -> Result<Vec<ExternalRepositoryKey>, String> {
        self.0.push(json!({"op": "listConfiguredExternalKeys"}));
        self.0.check("keysError")?;
        self.0
            .array("keys")?
            .iter()
            .map(|key| {
                Ok(ExternalRepositoryKey {
                    installation_external_id: str_at(key, "installationExternalId")?.to_owned(),
                    repository_external_id: str_at(key, "repositoryExternalId")?.to_owned(),
                })
            })
            .collect()
    }

    async fn list_by_external_repository(
        &self,
        key: &ExternalRepositoryKey,
    ) -> Result<Vec<LinkedTarget>, String> {
        self.0.push(json!({
            "op": "listByExternalRepository",
            "key": {
                "installationExternalId": key.installation_external_id,
                "repositoryExternalId": key.repository_external_id,
            },
        }));
        self.0.check("targetsError")?;
        // The capture fake serves the `targets` table by the key's position in `keys`.
        let index = self
            .0
            .array("keys")?
            .iter()
            .position(|existing| {
                existing
                    .get("installationExternalId")
                    .and_then(Value::as_str)
                    == Some(key.installation_external_id.as_str())
                    && existing.get("repositoryExternalId").and_then(Value::as_str)
                        == Some(key.repository_external_id.as_str())
            })
            .ok_or_else(|| "lookup key is not in fixture `keys`".to_owned())?;
        self.0
            .array("targets")?
            .get(index)
            .and_then(Value::as_array)
            .ok_or_else(|| "fixture `targets` has no entry for the key".to_owned())
            .map(|targets| {
                targets
                    .iter()
                    .map(target_from)
                    .collect::<Result<Vec<_>, _>>()
            })?
    }
}

#[async_trait]
impl RepositorySlugs for Handle {
    async fn repository_slug(
        &self,
        org_id: &str,
        repository_id: &str,
    ) -> Result<Option<String>, String> {
        self.0
            .push(json!({"op": "repositoriesGet", "orgId": org_id, "id": repository_id}));
        self.0.check("reposError")?;
        match self.0.array("repositories")?.iter().find(|repo| {
            repo.get("orgId").and_then(Value::as_str) == Some(org_id)
                && repo.get("id").and_then(Value::as_str) == Some(repository_id)
        }) {
            None => Ok(None),
            Some(repo) => Ok(Some(str_at(repo, "slug")?.to_owned())),
        }
    }
}

async fn replay(scenario: &Value) -> Result<(), String> {
    let name = str_at(scenario, "name")?;
    let kind = str_at(scenario, "kind")?;
    let input = scenario
        .get("input")
        .ok_or_else(|| format!("{name}: no input"))?;
    let harness = Arc::new(Harness {
        scenario: input.clone(),
        log: Mutex::new(Vec::new()),
    });
    let handle = Handle(Arc::clone(&harness));

    let (result, error) = match kind {
        "constant" => (json!(SEED_GITHUB_ISSUE_SOURCES_MIGRATION), Value::Null),
        "selected" => {
            let org_id = str_at(input, "orgId")?;
            let repository_name = str_at(input, "repositoryName")?;
            match github_issue_intake_selected(&handle, org_id, repository_name).await {
                Ok(selected) => (json!(selected), Value::Null),
                Err(error) => (Value::Null, json!(error)),
            }
        }
        "slugs_by_org" => match linked_github_slugs_by_org(&handle, &handle).await {
            Ok(slugs) => (json!(slugs), Value::Null),
            Err(error) => (Value::Null, json!(error)),
        },
        "project_repo_ids" => {
            let org_id = str_at(input, "orgId")?;
            let slugs = strings_at(input, "slugs")?.unwrap_or_default();
            match linked_github_project_repository_ids(&handle, &handle, org_id, &slugs).await {
                Ok(ids) => (json!(ids), Value::Null),
                Err(error) => (Value::Null, json!(error)),
            }
        }
        other => return Err(format!("{name}: unknown kind `{other}`")),
    };
    let calls = std::mem::take(&mut *lock(&harness.log));
    let actual = json!({"result": result, "error": error, "calls": calls});
    let expected = json!({
        "result": scenario.get("result").cloned().unwrap_or(Value::Null),
        "error": scenario.get("error").cloned().unwrap_or(Value::Null),
        "calls": scenario.get("calls").cloned().unwrap_or(Value::Null),
    });
    if actual != expected {
        return Err(format!(
            "{name} diverged\n expected: {expected}\n actual:   {actual}"
        ));
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn github_issue_intake_replay_matches_captured_js() -> Result<(), String> {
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
