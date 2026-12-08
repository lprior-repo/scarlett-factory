//! Replays the `issue-reconciler.js` scenarios captured from the installed JS (see `rust/MAP.md`)
//! against [`IssueReconciler`], run by run, with fake storage, intake, policy and clock. Every
//! summary, error and call log is compared exactly.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use factory_reconcile::card::Card;
use factory_reconcile::issue_reconciler::{
    CardSource, Clock, IssueIntake, IssueReconciler, ReconcilePolicy, ReconcileSummary,
    WorkItemStore,
};
use factory_reconcile::kept_cards::{Project, Scope};
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/issue_reconciler_capture.json");
const INTEGRATION_ID: &str = "github";

struct Harness {
    scenario: Value,
    kept: bool,
    now_ms: AtomicI64,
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

    /// The scenario's table entry for `key` under `table`, or `None` when the key is absent.
    fn entry(&self, table: &str, key: &str) -> Option<&Value> {
        self.scenario.get(table)?.as_object()?.get(key)
    }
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

fn scope_key(org_id: &str, id: &str) -> String {
    format!("{org_id}|{id}")
}

/// `undefined` is how the capture records a removed key.
fn metadata_json(metadata: &BTreeMap<String, Option<Value>>) -> Value {
    Value::Object(
        metadata
            .iter()
            .map(|(key, value)| {
                let value = value.clone().unwrap_or_else(|| json!({"$undefined": true}));
                (key.clone(), value)
            })
            .collect(),
    )
}

#[async_trait]
impl CardSource for Handle {
    fn kept(&self) -> bool {
        self.0.kept
    }

    async fn projects(&self) -> Result<Arc<Vec<Project>>, String> {
        self.0.push(json!({"op": "listAll"}));
        if let Some(error) = self.0.scenario.get("projectsError").and_then(Value::as_str) {
            return Err(error.to_owned());
        }
        let projects = self
            .0
            .scenario
            .get("projects")
            .and_then(Value::as_array)
            .ok_or("fixture `projects` is not an array")?;
        let projects = projects
            .iter()
            .map(|project| {
                Ok(Project {
                    org_id: str_at(project, "orgId")?.to_owned(),
                    id: str_at(project, "id")?.to_owned(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Arc::new(projects))
    }

    async fn cards(&self, scope: &Scope) -> Result<Arc<Vec<Card>>, String> {
        let key = scope_key(&scope.org_id, &scope.factory_project_id);
        self.0.push(json!({"op": "listShared", "key": key}));
        if let Some(error) = self.0.entry("cardsError", &key).and_then(Value::as_str) {
            return Err(error.to_owned());
        }
        let cards = match self.0.entry("cards", &key) {
            None => Vec::new(),
            Some(list) => list
                .as_array()
                .ok_or("fixture cards entry is not an array")?
                .iter()
                .map(card_from)
                .collect::<Result<Vec<_>, String>>()?,
        };
        Ok(Arc::new(cards))
    }
}

#[async_trait]
impl WorkItemStore for Handle {
    async fn get(&self, org_id: &str, id: &str) -> Result<Option<Card>, String> {
        self.0.push(json!({"op": "get", "orgId": org_id, "id": id}));
        match self.0.entry("stored", id) {
            None | Some(Value::Null) => Ok(None),
            Some(card) => card_from(card).map(Some),
        }
    }

    async fn sync_card(
        &self,
        org_id: &str,
        id: &str,
        user_id: &str,
        metadata: BTreeMap<String, Option<Value>>,
    ) -> Result<(), String> {
        self.0.push(json!({
            "op": "sync",
            "orgId": org_id,
            "id": id,
            "userId": user_id,
            "patch": {"metadata": metadata_json(&metadata)},
        }));
        match self.0.entry("syncError", id).and_then(Value::as_str) {
            Some(error) => Err(error.to_owned()),
            None => Ok(()),
        }
    }
}

fn throw_of(value: &Value) -> Option<&str> {
    value.get("$throw").and_then(Value::as_str)
}

/// Resolves and fetches a card's dispatch from the scenario's tables. Absent keys stand for
/// `undefined` in the capture; present ones (including `null`) are returned as they are.
#[async_trait]
impl IssueIntake for Handle {
    async fn resolve_intake_dispatch(
        &self,
        org_id: &str,
        external_source: &Value,
    ) -> Result<Option<Value>, String> {
        self.0.push(json!({
            "op": "resolve",
            "orgId": org_id,
            "externalSource": external_source,
        }));
        let reference = external_source
            .get("ref")
            .and_then(Value::as_str)
            .ok_or("fixture externalSource has no ref")?;
        match self.0.entry("resolve", reference) {
            None => Ok(None),
            Some(value) => match throw_of(value) {
                Some(error) => Err(error.to_owned()),
                None => Ok(Some(value.clone())),
            },
        }
    }

    async fn get_issue(&self, request: &Value) -> Result<Option<Value>, String> {
        let issue_id = str_at(request, "issueId")?;
        self.0.push(json!({"op": "getIssue", "issueId": issue_id}));
        match self.0.entry("issues", issue_id) {
            None => Ok(None),
            Some(value) => match throw_of(value) {
                Some(error) => Err(error.to_owned()),
                None => Ok(Some(value.clone())),
            },
        }
    }
}

#[async_trait]
impl ReconcilePolicy for Handle {
    fn matches(&self, card: &Card, target: &Value) -> Result<bool, String> {
        if let Some(error) = target.get("throw").and_then(Value::as_str) {
            return Err(error.to_owned());
        }
        Ok(target.get("cardId").and_then(Value::as_str) == Some(card.id.as_str()))
    }

    fn external_source(&self, card: &Card) -> Result<Option<Value>, String> {
        Ok(self.0.entry("externalSource", &card.id).cloned())
    }

    fn issue_id(&self, card: &Card) -> Result<Option<Value>, String> {
        Ok(self.0.entry("issueId", &card.id).cloned())
    }

    fn is_terminal(&self, card: &Card) -> Result<bool, String> {
        Ok(self.0.entry("terminal", &card.id) == Some(&Value::Bool(true)))
    }

    fn handles_closed(&self) -> bool {
        self.0.scenario.get("onClosed") == Some(&Value::Bool(true))
    }

    async fn on_closed(
        &self,
        card: &Card,
        issue: &Value,
        _project: &Project,
        _resolved: &Value,
    ) -> Result<Map<String, Value>, String> {
        self.0.push(json!({
            "op": "onClosed",
            "id": card.id,
            "issueState": issue.get("stateType").cloned().unwrap_or(Value::Null),
        }));
        match self.0.entry("onClosedMeta", &card.id) {
            None => Ok(Map::new()),
            Some(Value::Object(map)) => Ok(map.clone()),
            Some(_) => Err("fixture onClosedMeta is not an object".to_owned()),
        }
    }

    async fn metadata(
        &self,
        card: &Card,
        issue: &Value,
        _resolved: &Value,
    ) -> Result<Map<String, Value>, String> {
        self.0.push(json!({
            "op": "metadata",
            "id": card.id,
            "issueState": issue.get("stateType").cloned().unwrap_or(Value::Null),
        }));
        match self.0.entry("metadata", &card.id) {
            None => Ok(Map::new()),
            Some(value) => match throw_of(value) {
                Some(error) => Err(error.to_owned()),
                None => match value {
                    Value::Object(map) => Ok(map.clone()),
                    _ => Err("fixture metadata is not an object".to_owned()),
                },
            },
        }
    }
}

impl Clock for Handle {
    fn now_ms(&self) -> i64 {
        self.0.now_ms.load(Ordering::SeqCst)
    }
}

fn summary_json(summary: &ReconcileSummary) -> Value {
    let errors = summary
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
        "projects": summary.projects,
        "checked": summary.checked,
        "updated": summary.updated,
        "closed": summary.closed,
        "missing": summary.missing,
        "failed": summary.failed,
        "errors": errors,
    })
}

fn targets_of(run: &Value) -> Result<Option<Vec<Value>>, String> {
    match run.get("targets") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(targets)) => Ok(Some(targets.clone())),
        Some(_) => Err("fixture targets is neither null nor an array".to_owned()),
    }
}

fn scenario_runs(scenario: &Value) -> Result<&Vec<Value>, String> {
    scenario
        .get("runs")
        .and_then(Value::as_array)
        .ok_or_else(|| "fixture runs is not an array".to_owned())
}

fn build_harness(name: &str, input: &Value) -> Result<(Arc<Harness>, bool), String> {
    let kept = match str_at(input, "mode")? {
        "kept" => true,
        "storage" => false,
        other => return Err(format!("{name}: unknown mode {other}")),
    };
    let harness = Arc::new(Harness {
        scenario: input.clone(),
        kept,
        now_ms: AtomicI64::new(0),
        log: Mutex::new(Vec::new()),
    });
    Ok((harness, kept))
}

fn check_run(
    name: &str,
    index: usize,
    summary_and_error: (Value, Value),
    calls: Vec<Value>,
    run: &Value,
) -> Result<(), String> {
    let (summary, error) = summary_and_error;
    let actual = json!({"summary": summary, "error": error, "calls": calls});
    let expected = json!({
        "summary": run.get("summary").cloned().unwrap_or(Value::Null),
        "error": run.get("error").cloned().unwrap_or(Value::Null),
        "calls": run.get("calls").cloned().unwrap_or(Value::Null),
    });
    if actual != expected {
        return Err(format!(
            "{name}: run {index} diverged\n expected: {expected}\n actual:   {actual}"
        ));
    }
    Ok(())
}

async fn replay(scenario: &Value) -> Result<(), String> {
    let name = str_at(scenario, "name")?;
    let input = scenario.get("input").ok_or("fixture has no input")?;
    let (harness, _kept) = build_harness(name, input)?;
    let integration = str_at(input, "integrationId")?;
    if integration != INTEGRATION_ID {
        return Err(format!("{name}: unexpected integration {integration}"));
    }
    let reconciler = IssueReconciler::new(
        INTEGRATION_ID,
        Handle(harness.clone()),
        Handle(harness.clone()),
        Handle(harness.clone()),
        Handle(harness.clone()),
        Handle(harness.clone()),
    );

    let input_runs = input
        .get("runs")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{name}: input runs is not an array"))?;
    let captured_runs = scenario_runs(scenario)?;
    if input_runs.len() != captured_runs.len() {
        return Err(format!("{name}: input and captured run counts differ"));
    }
    for (index, (input_run, run)) in input_runs.iter().zip(captured_runs).enumerate() {
        let now_ms = input_run
            .get("nowMs")
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("{name}: run {index} has no nowMs"))?;
        harness.now_ms.store(now_ms, Ordering::SeqCst);
        lock(&harness.log).clear();

        let targets = targets_of(input_run)?;
        let outcome = match reconciler.run(targets.as_deref()).await {
            Ok(summary) => (summary_json(&summary), Value::Null),
            Err(error) => (Value::Null, json!(error)),
        };
        let calls = std::mem::take(&mut *lock(&harness.log));
        check_run(name, index, outcome, calls, run)?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn issue_reconciler_replay_matches_captured_js() -> Result<(), String> {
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
