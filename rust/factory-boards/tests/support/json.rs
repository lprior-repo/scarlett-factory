//! JSON conversions between the capture's values and the port's types.

use std::collections::HashMap;
use std::rc::Rc;

use factory_boards::decl::{ExitToolDecl, Flag, GoalDecl, OutcomeDecl, RunnerDecl};
use factory_boards::project_board_cache::{BoardDescription, Scope};
use factory_boards::{BoardRegistry, StoredBoard, StoredPhase};
use serde_json::{Map, Value, json};

pub type Res<T> = Result<T, String>;

pub fn text(value: &Value, key: &str) -> Res<String> {
    opt_text(value, key).ok_or_else(|| format!("missing string `{key}` in {value}"))
}

pub fn opt_text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub fn strings(value: &Value) -> Res<Vec<String>> {
    value
        .as_array()
        .ok_or_else(|| format!("expected an array of strings, got {value}"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("not a string: {item}"))
        })
        .collect()
}

pub fn scope_of(value: &Value) -> Res<Scope> {
    Ok(Scope::new(
        text(value, "orgId")?,
        text(value, "factoryProjectId")?,
    ))
}

pub fn scope_json(scope: &Scope) -> Value {
    json!({ "orgId": scope.org_id, "factoryProjectId": scope.factory_project_id })
}

fn runner_of(value: &Value) -> RunnerDecl {
    RunnerDecl {
        context: opt_text(value, "context"),
        skill: opt_text(value, "skill"),
        instructions: opt_text(value, "instructions"),
        goal: value.get("goal").map(|goal| GoalDecl {
            objective: opt_text(goal, "objective"),
            max_runs: goal.get("maxRuns").and_then(Value::as_f64),
        }),
    }
}

fn phase_of(value: &Value) -> Res<StoredPhase> {
    let outcomes = match value.get("outcomes").and_then(Value::as_array) {
        Some(items) => items
            .iter()
            .map(|item| {
                Ok(OutcomeDecl {
                    key: text(item, "key")?,
                    label: opt_text(item, "label"),
                    to: text(item, "to")?,
                })
            })
            .collect::<Res<Vec<_>>>()?,
        None => Vec::new(),
    };
    Ok(StoredPhase {
        key: text(value, "key")?,
        position: value
            .get("position")
            .and_then(Value::as_i64)
            .map_or(0, |at| at as i32),
        name: text(value, "name")?,
        description: opt_text(value, "description"),
        kind: text(value, "kind")?,
        next_phases: value.get("nextPhases").map(strings).transpose()?,
        runner: value.get("runner").map(runner_of),
        auto_start: value
            .get("autoStart")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        auto_start_when: value.get("autoStartWhen").cloned(),
        exit_tool: value.get("exitTool").map(|tool| ExitToolDecl {
            id: opt_text(tool, "id").unwrap_or_default(),
            auto_approve: tool
                .get("autoApprove")
                .and_then(Value::as_bool)
                .map(Flag::Bool),
            auto_approve_when: tool.get("autoApproveWhen").cloned(),
            ..ExitToolDecl::default()
        }),
        tools: value
            .get("tools")
            .map(strings)
            .transpose()?
            .unwrap_or_default(),
        outcomes,
    })
}

/// A stored row, or a board definition (a row without its metadata, which defaults to a seed's).
pub fn stored_of(value: &Value) -> Res<StoredBoard> {
    let phases = value
        .get("phases")
        .and_then(Value::as_array)
        .ok_or("a board needs phases")?
        .iter()
        .map(phase_of)
        .collect::<Res<Vec<_>>>()?;
    Ok(StoredBoard {
        key: text(value, "key")?,
        name: text(value, "name")?,
        revision: value
            .get("revision")
            .and_then(Value::as_i64)
            .map_or(1, |at| at as i32),
        created_by: opt_text(value, "createdBy").unwrap_or_else(|| "factory".to_owned()),
        updated_by: opt_text(value, "updatedBy").unwrap_or_else(|| "factory".to_owned()),
        description: opt_text(value, "description"),
        phases,
    })
}

fn put<T: Into<Value>>(map: &mut Map<String, Value>, key: &str, value: Option<T>) {
    if let Some(value) = value {
        map.insert(key.to_owned(), value.into());
    }
}

/// A JS number as JSON: a whole one prints without a fraction.
fn js_number(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9e15 {
        json!(number as i64)
    } else {
        json!(number)
    }
}

fn runner_json(runner: &RunnerDecl) -> Value {
    let mut map = Map::new();
    put(&mut map, "skill", runner.skill.clone());
    put(&mut map, "context", runner.context.clone());
    put(&mut map, "instructions", runner.instructions.clone());
    if let Some(goal) = &runner.goal {
        let mut inner = Map::new();
        put(&mut inner, "objective", goal.objective.clone());
        put(&mut inner, "maxRuns", goal.max_runs.map(js_number));
        map.insert("goal".to_owned(), Value::Object(inner));
    }
    Value::Object(map)
}

fn phase_json(phase: &StoredPhase) -> Value {
    let mut map = Map::new();
    put(&mut map, "key", Some(phase.key.clone()));
    put(&mut map, "name", Some(phase.name.clone()));
    put(&mut map, "description", phase.description.clone());
    put(&mut map, "kind", Some(phase.kind.clone()));
    put(&mut map, "nextPhases", phase.next_phases.clone());
    put(&mut map, "runner", phase.runner.as_ref().map(runner_json));
    if phase.auto_start {
        map.insert("autoStart".to_owned(), Value::Bool(true));
    }
    let exit = phase.exit_tool.as_ref().map(|tool| {
        let approve = match tool.auto_approve {
            Some(Flag::Bool(on)) => json!(on),
            _ => Value::Null,
        };
        let mut exit = Map::new();
        exit.insert("id".to_owned(), Value::String(tool.id.clone()));
        exit.insert("autoApprove".to_owned(), approve);
        if let Some(condition) = &tool.auto_approve_when {
            exit.insert("autoApproveWhen".to_owned(), condition.clone());
        }
        Value::Object(exit)
    });
    put(&mut map, "exitTool", exit);
    put(
        &mut map,
        "tools",
        (!phase.tools.is_empty()).then(|| phase.tools.clone()),
    );
    let outcomes: Vec<Value> = phase
        .outcomes
        .iter()
        .map(|outcome| json!({ "key": outcome.key, "label": outcome.label, "to": outcome.to }))
        .collect();
    put(
        &mut map,
        "outcomes",
        (!outcomes.is_empty()).then_some(outcomes),
    );
    Value::Object(map)
}

/// A board definition as `boardDefinitionOf` returns it and the journal records it: no row
/// metadata, no positions.
pub fn definition_json(board: &StoredBoard) -> Value {
    let mut map = Map::new();
    put(&mut map, "key", Some(board.key.clone()));
    put(&mut map, "name", Some(board.name.clone()));
    put(&mut map, "description", board.description.clone());
    let phases: Vec<Value> = board.phases.iter().map(phase_json).collect();
    map.insert("phases".to_owned(), Value::Array(phases));
    Value::Object(map)
}

/// Object ids in first-seen order, as the capture's `WeakMap` assigned them. Everything handed an
/// id is kept alive so an address is never reused.
#[derive(Default)]
pub struct Ids {
    ids: HashMap<usize, u64>,
    keep: Vec<Rc<dyn std::any::Any>>,
}

impl Ids {
    pub fn id<T: 'static>(&mut self, value: &Rc<T>) -> u64 {
        let address = Rc::as_ptr(value) as usize;
        let next = self.ids.len() as u64 + 1;
        let id = *self.ids.entry(address).or_insert(next);
        if id == next {
            self.keep.push(Rc::clone(value) as Rc<dyn std::any::Any>);
        }
        id
    }

    pub fn registry(&mut self, registry: &Rc<BoardRegistry>) -> Value {
        let boards: Vec<Value> = registry
            .values()
            .map(|board| definition_json(&factory_boards::board_definition_of(board)))
            .collect();
        json!({ "obj": self.id(registry), "boards": boards })
    }

    pub fn description(&mut self, description: &Rc<BoardDescription>) -> Value {
        let obj = self.id(description);
        let registry = self.registry(&description.registry);
        let details: Vec<Value> = description
            .details
            .iter()
            .map(|(key, detail)| {
                json!([key, {
                    "source": detail.source.as_str(),
                    "editable": detail.editable,
                    "problems": detail.problems,
                }])
            })
            .collect();
        json!({ "obj": obj, "registry": registry, "details": details, "problems": description.problems })
    }
}
