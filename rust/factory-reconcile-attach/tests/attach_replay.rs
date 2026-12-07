//! Replays the `attachJiraIssueReconciler` scenarios captured from the installed JS (see
//! `rust/MAP.md`) against [`attach_jira`], with fake host domains driven by each scenario's input.
//! The attach result, the summary and the `rules.ingest` inputs are compared exactly.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use factory_jira::binding_scope::{IntakeBindingRules, LabelSlice, SourceBinding};
use factory_reconcile::card::Card;
use factory_reconcile::intake_discovery::{IntakeConfig, IntakeSelection, ProjectList};
use factory_reconcile::issue_reconciler::{
    CardSource, Clock, IssueIntake, ReconcileError, WorkItemStore,
};
use factory_reconcile::kept_cards::{Project, Scope};
use factory_reconcile_attach::attach::{AttachedSweep, JiraAttachDeps};
use factory_reconcile_attach::host::{
    ActiveIssues, ActivePage, Bindings, RuleIngest, TerminalPhase,
};
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/attach_capture.json");

type Shared<T> = Arc<Mutex<T>>;

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The scenario's fake host state. `stages` maps a card id to its phase, read by [`Terminal`].
struct World {
    scenario: Value,
    ingest_inputs: Shared<Vec<Value>>,
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a Value, String> {
    value
        .get(key)
        .ok_or_else(|| format!("fixture missing `{key}`"))
}

fn text(value: &Value, key: &str) -> Result<String, String> {
    field(value, key)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("fixture `{key}` is not a string"))
}

fn card_from(value: &Value) -> Result<Card, String> {
    let object_of = |key: &str| -> Map<String, Value> {
        value
            .get(key)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };
    let work_item_metadata = value
        .get("workItem")
        .and_then(|item| item.get("metadata"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    Ok(Card {
        id: text(value, "id")?,
        factory_project_id: text(value, "factoryProjectId")?,
        external_source: value.get("externalSource").cloned(),
        metadata: object_of("metadata"),
        work_item_metadata,
    })
}

fn stage_of(value: &Value) -> String {
    value
        .get("stages")
        .and_then(Value::as_array)
        .and_then(|stages| stages.first())
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

impl World {
    fn table(&self, key: &str) -> Option<&Map<String, Value>> {
        self.scenario.get(key).and_then(Value::as_object)
    }

    fn projects(&self) -> Result<Vec<Project>, String> {
        field(&self.scenario, "projects")?
            .as_array()
            .ok_or("fixture `projects` is not an array")?
            .iter()
            .map(|project| {
                Ok(Project {
                    org_id: text(project, "orgId")?,
                    id: text(project, "id")?,
                })
            })
            .collect()
    }

    fn cards_of(&self, project_id: &str) -> Result<Vec<Card>, String> {
        let Some(cards) = self.table("cards").and_then(|table| table.get(project_id)) else {
            return Ok(Vec::new());
        };
        cards
            .as_array()
            .ok_or("fixture cards is not an array")?
            .iter()
            .map(card_from)
            .collect()
    }

    fn stored(&self, id: &str) -> Result<Option<Card>, String> {
        let stored = field(&self.scenario, "storedCards")?
            .as_array()
            .ok_or("fixture storedCards is not an array")?;
        stored
            .iter()
            .find(|card| card.get("id").and_then(Value::as_str) == Some(id))
            .map(card_from)
            .transpose()
    }

    fn stage(&self, card_id: &str) -> String {
        let all = self
            .table("cards")
            .into_iter()
            .flatten()
            .flat_map(|(_, cards)| cards.as_array().into_iter().flatten());
        let stored = self
            .scenario
            .get("storedCards")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        all.chain(stored)
            .find(|card| card.get("id").and_then(Value::as_str) == Some(card_id))
            .map(stage_of)
            .unwrap_or_default()
    }
}

struct Terminal(Arc<World>);

impl TerminalPhase for Terminal {
    fn is_terminal(&self, card: &Card) -> Result<bool, String> {
        Ok(self.0.stage(&card.id) == "done")
    }
}

struct Store(Arc<World>);

#[async_trait]
impl WorkItemStore for Store {
    async fn get(&self, _org_id: &str, id: &str) -> Result<Option<Card>, String> {
        self.0.stored(id)
    }

    async fn sync_card(
        &self,
        _org_id: &str,
        _id: &str,
        _user_id: &str,
        _metadata: BTreeMap<String, Option<Value>>,
    ) -> Result<(), String> {
        Ok(())
    }
}

struct Cards {
    world: Arc<World>,
    kept: bool,
}

#[async_trait]
impl CardSource for Cards {
    fn kept(&self) -> bool {
        self.kept
    }

    async fn projects(&self) -> Result<Arc<Vec<Project>>, String> {
        self.world.projects().map(Arc::new)
    }

    async fn cards(&self, scope: &Scope) -> Result<Arc<Vec<Card>>, String> {
        self.world.cards_of(&scope.factory_project_id).map(Arc::new)
    }
}

struct Intake(Arc<World>);

#[async_trait]
impl IssueIntake for Intake {
    async fn resolve_intake_dispatch(
        &self,
        _org_id: &str,
        external_source: &Value,
    ) -> Result<Option<Value>, String> {
        let id = external_source
            .get("externalId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        Ok(self
            .0
            .table("resolve")
            .and_then(|table| table.get(id))
            .cloned())
    }

    async fn get_issue(&self, request: &Value) -> Result<Option<Value>, String> {
        let id = request
            .get("issueId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        Ok(self
            .0
            .table("issues")
            .and_then(|table| table.get(id))
            .cloned())
    }
}

struct Projects(Arc<World>);

#[async_trait]
impl ProjectList for Projects {
    async fn list_all(&self) -> Result<Vec<Project>, String> {
        self.0.projects()
    }
}

struct Config(Arc<World>);

#[async_trait]
impl IntakeConfig for Config {
    async fn ensure_ready(&self) -> Result<(), String> {
        Ok(())
    }

    async fn get_config(
        &self,
        _org_id: &str,
        integration_ids: &[String],
    ) -> Result<BTreeMap<String, IntakeSelection>, String> {
        let mut out = BTreeMap::new();
        for id in integration_ids {
            let Some(entry) = self.0.scenario.get("config").and_then(|c| c.get(id)) else {
                continue;
            };
            let source_ids = entry.get("sourceIds").and_then(Value::as_array).map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });
            out.insert(
                id.clone(),
                IntakeSelection {
                    enabled: entry
                        .get("enabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    source_ids,
                },
            );
        }
        Ok(out)
    }
}

struct Bound(Arc<World>);

#[async_trait]
impl Bindings for Bound {
    async fn list_bindings(
        &self,
        _org_id: &str,
        _integration_id: &str,
    ) -> Result<Vec<SourceBinding>, String> {
        field(&self.0.scenario, "bindings")?
            .as_array()
            .ok_or("fixture bindings is not an array")?
            .iter()
            .map(|binding| {
                Ok(SourceBinding {
                    source_id: text(binding, "sourceId")?,
                    factory_project_id: text(binding, "factoryProjectId")?,
                    labels: binding
                        .get("labels")
                        .and_then(Value::as_array)
                        .map(|labels| {
                            labels
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        }),
                    created_at_ms: binding
                        .get("createdAtMs")
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                })
            })
            .collect()
    }
}

/// The scenarios use only all-issues bindings, so no label slice applies.
struct AllIssues;

impl IntakeBindingRules for AllIssues {
    fn label_slice(&self, _binding: &SourceBinding, _siblings: &[SourceBinding]) -> LabelSlice {
        LabelSlice {
            include: None,
            exclude: Vec::new(),
        }
    }

    fn takes_issue(
        &self,
        _binding: &SourceBinding,
        _siblings: &[SourceBinding],
        _labels: &[String],
    ) -> bool {
        true
    }
}

struct Active(Arc<World>);

#[async_trait]
impl ActiveIssues for Active {
    async fn list_active(
        &self,
        cursor: Option<&str>,
        scope: &factory_jira::binding_scope::ScopedSource,
    ) -> Result<ActivePage, String> {
        if cursor.is_some() {
            return Err("fixture has no second page".to_owned());
        }
        let page = self
            .0
            .table("pages")
            .and_then(|pages| pages.get(&scope.project_id))
            .and_then(|pages| pages.get("first"))
            .ok_or("fixture has no page for source")?;
        Ok(ActivePage {
            issues: page
                .get("issues")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            next_cursor: None,
        })
    }
}

struct Rules {
    world: Arc<World>,
}

#[async_trait]
impl RuleIngest for Rules {
    async fn ingest(&self, input: &Value) -> Result<(), String> {
        lock(&self.world.ingest_inputs).push(input.clone());
        match self
            .world
            .scenario
            .get("ingestError")
            .and_then(Value::as_str)
        {
            Some(error) => Err(error.to_owned()),
            None => Ok(()),
        }
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        0
    }
}

fn error_json(error: &ReconcileError) -> Value {
    let mut out = Map::new();
    out.insert("projectId".to_owned(), json!(error.project_id));
    if let Some(work_item_id) = &error.work_item_id {
        out.insert("workItemId".to_owned(), json!(work_item_id));
    }
    out.insert("error".to_owned(), json!(error.error));
    Value::Object(out)
}

/// Runs one scenario and returns its output in the fixture's shape.
async fn run_scenario(scenario: &Value) -> Result<(Value, Vec<Value>), String> {
    let world = Arc::new(World {
        scenario: scenario.clone(),
        ingest_inputs: Arc::new(Mutex::new(Vec::new())),
    });
    let kept = scenario
        .get("keptCards")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_runtime = scenario
        .get("runtime")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_resolve = scenario
        .get("hasResolve")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let deps = has_runtime.then(|| JiraAttachDeps {
        cards: Cards {
            world: Arc::clone(&world),
            kept,
        },
        storage: Store(Arc::clone(&world)),
        intake: has_resolve.then(|| Intake(Arc::clone(&world))),
        terminal: Terminal(Arc::clone(&world)),
        clock: FixedClock,
        projects: Projects(Arc::clone(&world)),
        config: Config(Arc::clone(&world)),
        bindings: Bound(Arc::clone(&world)),
        active: Active(Arc::clone(&world)),
        binding_rules: AllIssues,
        rules: Rules {
            world: Arc::clone(&world),
        },
    });
    let Some(sweep) = deps.and_then(JiraAttachDeps::attach) else {
        return Ok((json!({"attached": false}), Vec::new()));
    };
    let summary = sweep.run().await?;
    let base = &summary.base;
    let output = json!({
        "attached": true,
        "summary": {
            "projects": base.projects,
            "checked": base.checked,
            "updated": base.updated,
            "closed": base.closed,
            "missing": base.missing,
            "failed": base.failed,
            "errors": base.errors.iter().map(error_json).collect::<Vec<_>>(),
            "observed": summary.observed,
        },
    });
    let inputs = lock(&world.ingest_inputs).clone();
    Ok((output, inputs))
}

#[tokio::test]
async fn attach_scenarios_match_the_js_capture() -> Result<(), String> {
    let fixture: Vec<Value> = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    for entry in &fixture {
        let name = text(entry, "name")?;
        let expected = field(entry, "output")?;
        let (actual, inputs) = run_scenario(field(entry, "input")?).await?;
        if &actual != expected {
            return Err(format!("{name}: output {actual} != {expected}"));
        }
        let expected_inputs: Vec<&Value> = field(entry, "log")?
            .as_array()
            .ok_or("fixture log is not an array")?
            .iter()
            .filter(|call| call.get("call").and_then(Value::as_str) == Some("rules.ingest"))
            .filter_map(|call| call.get("input"))
            .collect();
        let actual_inputs: Vec<&Value> = inputs.iter().collect();
        if actual_inputs != expected_inputs {
            return Err(format!(
                "{name}: rules.ingest inputs {actual_inputs:?} != {expected_inputs:?}"
            ));
        }
    }
    Ok(())
}
