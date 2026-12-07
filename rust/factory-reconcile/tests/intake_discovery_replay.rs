//! Replays the `intake-discovery.js` scenarios captured from the installed JS (see `rust/MAP.md`)
//! against [`IntakeDiscovery`], with fake base sweep, projects, intake config, issue sources and
//! ingest. Every summary, error and call log is compared exactly.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use factory_reconcile::intake_discovery::{
    IntakeBatch, IntakeConfig, IntakeDiscovery, IntakeIngest, IntakeSelection, IssueListPage,
    IssuePage, IssueSources, ProjectList, Sweep,
};
use factory_reconcile::issue_reconciler::{ReconcileError, ReconcileSummary};
use factory_reconcile::kept_cards::Project;
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/intake_discovery_capture.json");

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

    /// A failure as the fixture records it: a message, or `{raw}` for a thrown non-Error value.
    fn failure(value: &Value) -> Result<(), String> {
        Err(error_text(value))
    }

    fn check(&self, key: &str) -> Result<(), String> {
        match self.scenario.get(key) {
            None | Some(Value::Null) => Ok(()),
            Some(value) => Self::failure(value),
        }
    }

    /// The scenario's table under `key`; an absent table has no entries.
    fn table(&self, key: &str) -> Option<&Map<String, Value>> {
        self.scenario.get(key).and_then(Value::as_object)
    }

    fn projects(&self) -> Result<Vec<Project>, String> {
        self.scenario
            .get("projects")
            .and_then(Value::as_array)
            .ok_or("fixture `projects` is not an array")?
            .iter()
            .map(|project| {
                Ok(Project {
                    org_id: str_at(project, "orgId")?.to_owned(),
                    id: str_at(project, "id")?.to_owned(),
                })
            })
            .collect()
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

/// The base sweep's counts as the fixture's `reconcile` object gives them.
fn reconcile_summary(value: &Value) -> Result<ReconcileSummary, String> {
    let count = |key: &str| -> Result<usize, String> {
        value
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|count| usize::try_from(count).ok())
            .ok_or_else(|| format!("fixture reconcile `{key}` is not a count"))
    };
    let errors = value
        .get("errors")
        .and_then(Value::as_array)
        .ok_or("fixture reconcile `errors` is not an array")?
        .iter()
        .map(|error| {
            Ok(ReconcileError {
                project_id: str_at(error, "projectId")?.to_owned(),
                work_item_id: error
                    .get("workItemId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                error: str_at(error, "error")?.to_owned(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(ReconcileSummary {
        projects: count("projects")?,
        checked: count("checked")?,
        updated: count("updated")?,
        closed: count("closed")?,
        missing: count("missing")?,
        failed: count("failed")?,
        errors,
    })
}

#[async_trait]
impl Sweep for Handle {
    async fn sweep(&self) -> Result<ReconcileSummary, String> {
        self.0.push(json!({"op": "reconcile"}));
        self.0.check("reconcileError")?;
        let reconcile = self
            .0
            .scenario
            .get("reconcile")
            .ok_or("fixture has no `reconcile` summary")?;
        reconcile_summary(reconcile)
    }
}

#[async_trait]
impl ProjectList for Handle {
    async fn list_all(&self) -> Result<Vec<Project>, String> {
        self.0.push(json!({"op": "listAll"}));
        self.0.check("listError")?;
        self.0.projects()
    }
}

#[async_trait]
impl IntakeConfig for Handle {
    async fn ensure_ready(&self) -> Result<(), String> {
        self.0.push(json!({"op": "ensureReady"}));
        self.0.check("ensureError")
    }

    async fn get_config(
        &self,
        org_id: &str,
        integration_ids: &[String],
    ) -> Result<BTreeMap<String, IntakeSelection>, String> {
        self.0.push(json!({
            "op": "getConfig",
            "orgId": org_id,
            "integrationIds": integration_ids,
        }));
        if let Some(error) = self
            .0
            .table("configError")
            .and_then(|table| table.get(org_id))
        {
            return Self::fail(error);
        }
        let mut selections = BTreeMap::new();
        if let Some(config) = self
            .0
            .table("config")
            .and_then(|table| table.get(org_id))
            .and_then(Value::as_object)
        {
            for (integration_id, selection) in config {
                let enabled = selection
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                selections.insert(
                    integration_id.clone(),
                    IntakeSelection {
                        enabled,
                        source_ids: strings_at(selection, "sourceIds")?,
                    },
                );
            }
        }
        Ok(selections)
    }
}

impl Handle {
    fn fail<T>(value: &Value) -> Result<T, String> {
        Err(error_text(value))
    }
}

/// One board source. Its `byCursor` table maps the cursor (`""` for the first page) to a page.
struct Source {
    harness: Arc<Harness>,
    project_id: String,
    index: usize,
    by_cursor: Value,
}

#[async_trait]
impl IssueListPage for Source {
    async fn page(&self, cursor: Option<&str>) -> Result<IssuePage, String> {
        self.harness.push(json!({
            "op": "listPage",
            "id": self.project_id,
            "source": self.index,
            "cursor": cursor.map_or_else(|| json!({"$undefined": true}), |c| json!(c)),
        }));
        let key = cursor.unwrap_or("");
        let page = self
            .by_cursor
            .get(key)
            .ok_or_else(|| format!("no page for cursor {key}"))?;
        if let Some(error) = page.get("error") {
            return Err(error_text(error));
        }
        let issues = page
            .get("issues")
            .and_then(Value::as_array)
            .ok_or("fixture page `issues` is not an array")?
            .clone();
        let next_cursor = match page.get("nextCursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(next)) => Some(next.clone()),
            Some(_) => return Err("fixture `nextCursor` is not a string".to_owned()),
        };
        Ok(IssuePage {
            issues,
            next_cursor,
        })
    }
}

#[async_trait]
impl IssueSources for Handle {
    async fn open(
        &self,
        project: &Project,
        source_ids: &[String],
    ) -> Result<Vec<Box<dyn IssueListPage>>, String> {
        self.0.push(json!({
            "op": "open",
            "orgId": project.org_id,
            "id": project.id,
            "sourceIds": source_ids,
        }));
        let entry = self
            .0
            .table("open")
            .and_then(|table| table.get(&project.id));
        if let Some(error) = entry.and_then(|entry| entry.get("openError")) {
            return Self::fail(error);
        }
        let sources = entry
            .and_then(|entry| entry.get("sources"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        sources
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let by_cursor = source
                    .get("byCursor")
                    .cloned()
                    .ok_or("fixture source has no `byCursor`")?;
                Ok(Box::new(Source {
                    harness: Arc::clone(&self.0),
                    project_id: project.id.clone(),
                    index,
                    by_cursor,
                }) as Box<dyn IssueListPage>)
            })
            .collect()
    }
}

#[async_trait]
impl IntakeIngest for Handle {
    async fn ingest(&self, batch: IntakeBatch<'_>) -> Result<(), String> {
        self.0.push(json!({
            "op": "ingest",
            "orgId": batch.org_id,
            "userId": batch.user_id,
            "factoryProjectId": batch.factory_project_id,
            "issues": batch.issues,
        }));
        if let Some(error) = self
            .0
            .table("ingestError")
            .and_then(|table| table.get(batch.factory_project_id))
        {
            return Self::fail(error);
        }
        Ok(())
    }
}

/// `discovery.run()` as the fixture records it: the summary with `observed` added, or the error.
fn summary_json(summary: &factory_reconcile::intake_discovery::DiscoverySummary) -> Value {
    let errors = summary
        .base
        .errors
        .iter()
        .map(|error| {
            let mut entry = json!({"projectId": error.project_id, "error": error.error});
            if let Some(work_item_id) = &error.work_item_id {
                entry["workItemId"] = json!(work_item_id);
            }
            entry
        })
        .collect::<Vec<_>>();
    json!({
        "projects": summary.base.projects,
        "checked": summary.base.checked,
        "updated": summary.base.updated,
        "closed": summary.base.closed,
        "missing": summary.base.missing,
        "failed": summary.base.failed,
        "errors": errors,
        "observed": summary.observed,
    })
}

async fn replay(scenario: &Value) -> Result<(), String> {
    let name = str_at(scenario, "name")?;
    let input = scenario
        .get("input")
        .ok_or_else(|| format!("{name}: no input"))?;
    let integration_id = str_at(input, "integrationId")?;
    let harness = Arc::new(Harness {
        scenario: input.clone(),
        log: Mutex::new(Vec::new()),
    });
    let handle = Handle(Arc::clone(&harness));
    let mut discovery = IntakeDiscovery::new(
        integration_id,
        handle.clone(),
        handle.clone(),
        handle.clone(),
        handle.clone(),
        handle,
    );
    if let Some(max_pages) = input.get("maxPages").and_then(Value::as_u64) {
        let max_pages = usize::try_from(max_pages).map_err(|error| error.to_string())?;
        discovery = discovery.with_max_pages(max_pages);
    }

    let (summary, error) = match discovery.run().await {
        Ok(summary) => (summary_json(&summary), Value::Null),
        Err(error) => (Value::Null, json!(error)),
    };
    let calls = std::mem::take(&mut *lock(&harness.log));
    let actual = json!({"summary": summary, "error": error, "calls": calls});
    let expected = json!({
        "summary": scenario.get("summary").cloned().unwrap_or(Value::Null),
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
async fn intake_discovery_replay_matches_captured_js() -> Result<(), String> {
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
