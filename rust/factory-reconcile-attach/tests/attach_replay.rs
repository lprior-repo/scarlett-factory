//! Replays the `attachJiraIssueReconciler` scenarios captured from the installed JS (see
//! `rust/MAP.md`) against [`attach_jira`], with fake host domains driven by each scenario's input.
//! The attach result, the summary and the full ordered host call log are compared exactly.
//! The terminal check runs the real [`BoardTerminal`] over the default `work` board kinds.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use factory_board_engine::board::Board;
use factory_jira::binding_scope::{IntakeBindingRules, LabelSlice, ScopedSource, SourceBinding};
use factory_reconcile::card::Card;
use factory_reconcile::intake_discovery::{IntakeConfig, IntakeSelection, ProjectList};
use factory_reconcile::issue_reconciler::{
    CardSource, Clock, IssueIntake, ReconcileError, WorkItemStore,
};
use factory_reconcile::kept_cards::{Project, Scope};
use factory_reconcile_attach::attach::{AttachedSweep, JiraAttachDeps};
use factory_reconcile_attach::host::{ActiveIssues, ActivePage, Bindings, BoardSource, RuleIngest};
use factory_reconcile_attach::terminal::BoardTerminal;
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/attach_capture.json");
const WORK_BOARD: &str = include_str!("fixtures/work_board_kinds.json");

type Shared<T> = Arc<Mutex<T>>;
type Log = Shared<Vec<Value>>;

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `$undefined` marks an absent value in the capture, as `enc` writes it.
fn undefined() -> Value {
    json!({"$undefined": true})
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

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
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
        stages: strings(value.get("stages")),
        board: value
            .get("board")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// The label rules of `storage/domains/intake/base.js` (`bindingLabelSlice`, `bindingTakesIssue`),
/// transcribed because the intake domain is not ported. Stands in for that dependency here.
struct Oracle;

fn normalize(label: &str) -> String {
    label.trim().to_lowercase()
}

impl IntakeBindingRules for Oracle {
    fn label_slice(&self, binding: &SourceBinding, siblings: &[SourceBinding]) -> LabelSlice {
        let labelled = siblings
            .iter()
            .filter(|s| s.labels.is_some() && s.factory_project_id != binding.factory_project_id);
        match &binding.labels {
            None => LabelSlice {
                include: None,
                exclude: labelled
                    .flat_map(|s| s.labels.clone().unwrap_or_default())
                    .collect(),
            },
            Some(include) => LabelSlice {
                include: Some(include.clone()),
                exclude: labelled
                    .filter(|s| precedes(s, binding))
                    .flat_map(|s| s.labels.clone().unwrap_or_default())
                    .collect(),
            },
        }
    }

    fn takes_issue(
        &self,
        binding: &SourceBinding,
        siblings: &[SourceBinding],
        labels: &[String],
    ) -> bool {
        let carried: Vec<String> = labels.iter().map(|l| normalize(l)).collect();
        let slice = self.label_slice(binding, siblings);
        if slice
            .exclude
            .iter()
            .any(|l| carried.contains(&normalize(l)))
        {
            return false;
        }
        match &slice.include {
            None => true,
            Some(include) => include.iter().any(|l| carried.contains(&normalize(l))),
        }
    }
}

/// `inPrecedenceOrder`: by createdAt, then factoryProjectId.
fn precedes(left: &SourceBinding, right: &SourceBinding) -> bool {
    match left.created_at_ms.cmp(&right.created_at_ms) {
        std::cmp::Ordering::Equal => left.factory_project_id <= right.factory_project_id,
        other => other == std::cmp::Ordering::Less,
    }
}

/// The installed `work` board, as the default board registry ships it.
struct WorkBoards {
    work: Board,
}

impl WorkBoards {
    fn load() -> Result<Self, String> {
        let boards: Vec<Value> = serde_json::from_str(WORK_BOARD).map_err(|e| e.to_string())?;
        let work = boards
            .iter()
            .find(|board| board.get("id").and_then(Value::as_str) == Some("work"))
            .and_then(|board| board.get("phases").and_then(Value::as_object).cloned())
            .ok_or("work board kinds fixture has no `work` board")?;
        Ok(Self {
            work: Board::new(work),
        })
    }
}

impl BoardSource for WorkBoards {
    fn board(&self, _factory_project_id: &str, board_id: &str) -> Option<&Board> {
        (board_id == "work").then_some(&self.work)
    }
}

/// The scenario's fake host state. Every host call appends its JS-shaped entry to `log`.
struct World {
    scenario: Value,
    log: Log,
}

impl World {
    fn record(&self, entry: Value) {
        lock(&self.log).push(entry);
    }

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
        field(&self.scenario, "storedCards")?
            .as_array()
            .ok_or("fixture storedCards is not an array")?
            .iter()
            .find(|card| card.get("id").and_then(Value::as_str) == Some(id))
            .map(card_from)
            .transpose()
    }
}

struct Store(Arc<World>);

#[async_trait]
impl WorkItemStore for Store {
    async fn get(&self, org_id: &str, id: &str) -> Result<Option<Card>, String> {
        self.0.record(json!({
            "call": "workItems.get",
            "scope": {"orgId": org_id, "id": id},
        }));
        self.0.stored(id)
    }

    async fn sync_card(
        &self,
        org_id: &str,
        id: &str,
        user_id: &str,
        metadata: BTreeMap<String, Option<Value>>,
    ) -> Result<(), String> {
        let metadata: Map<String, Value> = metadata
            .into_iter()
            .map(|(key, value)| (key, value.unwrap_or_else(undefined)))
            .collect();
        self.0.record(json!({
            "call": "workItems.syncCard",
            "args": {
                "orgId": org_id,
                "id": id,
                "userId": user_id,
                "patch": {"metadata": metadata},
            },
        }));
        Ok(())
    }
}

/// Cards of the factory projects: `workItems.listShared`, or `keptCards` when the runtime keeps
/// them (`kept.projects`/`kept.cards`).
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
        if self.kept {
            self.world.record(json!({"call": "kept.projects"}));
        } else {
            self.world.record(json!({"call": "projects.listAll"}));
        }
        self.world.projects().map(Arc::new)
    }

    async fn cards(&self, scope: &Scope) -> Result<Arc<Vec<Card>>, String> {
        let call = if self.kept {
            "kept.cards"
        } else {
            "workItems.listShared"
        };
        self.world.record(json!({
            "call": call,
            "scope": {
                "orgId": scope.org_id,
                "factoryProjectId": scope.factory_project_id,
            },
        }));
        self.world.cards_of(&scope.factory_project_id).map(Arc::new)
    }
}

struct Intake(Arc<World>);

#[async_trait]
impl IssueIntake for Intake {
    async fn resolve_intake_dispatch(
        &self,
        org_id: &str,
        external_source: &Value,
    ) -> Result<Option<Value>, String> {
        self.0.record(json!({
            "call": "jira.intake.resolveIntakeDispatch",
            "args": {"orgId": org_id, "externalSource": external_source},
        }));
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
        self.0
            .record(json!({"call": "jira.intake.getIssue", "req": request}));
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
        self.0.record(json!({"call": "projects.listAll"}));
        self.0.projects()
    }
}

struct Config(Arc<World>);

#[async_trait]
impl IntakeConfig for Config {
    async fn ensure_ready(&self) -> Result<(), String> {
        self.0.record(json!({"call": "storage.intake.ensureReady"}));
        Ok(())
    }

    async fn get_config(
        &self,
        org_id: &str,
        integration_ids: &[String],
    ) -> Result<BTreeMap<String, IntakeSelection>, String> {
        self.0.record(json!({
            "call": "storage.intake.getConfig",
            "args": {"orgId": org_id, "integrationIds": integration_ids},
        }));
        let mut out = BTreeMap::new();
        for id in integration_ids {
            let Some(entry) = self.0.scenario.get("config").and_then(|c| c.get(id)) else {
                continue;
            };
            let source_ids = entry
                .get("sourceIds")
                .and_then(Value::as_array)
                .map(|_| strings(entry.get("sourceIds")));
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
        org_id: &str,
        integration_id: &str,
    ) -> Result<Vec<SourceBinding>, String> {
        self.0.record(json!({
            "call": "storage.intake.listBindings",
            "args": {"orgId": org_id, "integrationId": integration_id},
        }));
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
                        .map(|_| strings(binding.get("labels"))),
                    created_at_ms: binding
                        .get("createdAtMs")
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                })
            })
            .collect()
    }
}

struct Active(Arc<World>);

#[async_trait]
impl ActiveIssues for Active {
    async fn list_active(
        &self,
        cursor: Option<&str>,
        scope: &ScopedSource,
    ) -> Result<ActivePage, String> {
        self.0.record(json!({
            "call": "jira.listActiveIssues",
            "cursor": cursor.map_or_else(undefined, |c| json!(c)),
            "scopes": [{
                "projectId": scope.project_id,
                "include": scope.slice.include,
                "exclude": scope.slice.exclude,
            }],
        }));
        let page = self
            .0
            .table("pages")
            .and_then(|pages| pages.get(&scope.project_id))
            .and_then(|pages| pages.get(cursor.unwrap_or("first")))
            .ok_or("fixture has no page for source")?;
        Ok(ActivePage {
            issues: page
                .get("issues")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            next_cursor: page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}

struct Rules(Arc<World>);

#[async_trait]
impl RuleIngest for Rules {
    async fn ingest(&self, input: &Value) -> Result<(), String> {
        self.0
            .record(json!({"call": "rules.ingest", "input": input}));
        match self.0.scenario.get("ingestError").and_then(Value::as_str) {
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

/// Runs one scenario and returns its output in the fixture's shape and the host call log.
async fn run_scenario(scenario: &Value) -> Result<(Value, Vec<Value>), String> {
    let world = Arc::new(World {
        scenario: scenario.clone(),
        log: Arc::new(Mutex::new(Vec::new())),
    });
    let flag = |key: &str| scenario.get(key).and_then(Value::as_bool).unwrap_or(false);
    let kept = flag("keptCards");
    let boards = WorkBoards::load()?;
    let deps = flag("runtime").then(|| JiraAttachDeps {
        cards: Cards {
            world: Arc::clone(&world),
            kept,
        },
        storage: Store(Arc::clone(&world)),
        intake: flag("hasResolve").then(|| Intake(Arc::clone(&world))),
        terminal: BoardTerminal::new(boards),
        clock: FixedClock,
        projects: Projects(Arc::clone(&world)),
        config: Config(Arc::clone(&world)),
        bindings: Bound(Arc::clone(&world)),
        active: Active(Arc::clone(&world)),
        binding_rules: Oracle,
        rules: Rules(Arc::clone(&world)),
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
    let log = lock(&world.log).clone();
    Ok((output, log))
}

#[tokio::test]
async fn attach_scenarios_match_the_js_capture() -> Result<(), String> {
    let fixture: Vec<Value> = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    for entry in &fixture {
        let name = text(entry, "name")?;
        let expected = field(entry, "output")?;
        let (actual, log) = run_scenario(field(entry, "input")?).await?;
        if &actual != expected {
            return Err(format!("{name}: output {actual} != {expected}"));
        }
        let expected_log = field(entry, "log")?
            .as_array()
            .ok_or("fixture log is not an array")?;
        if &log != expected_log {
            return Err(format!("{name}: call log {log:?} != {expected_log:?}"));
        }
    }
    Ok(())
}
