//! Declaration-JSON readers shared by the board replay tests.
#![allow(dead_code)]

use std::error::Error;

use factory_boards::decl::{
    BoardDecl, Callable, EventRulesDecl, ExitToolDecl, Flag, GoalDecl, Handler, OutcomeDecl,
    PhaseDecl, RunnerDecl, SourceClosedDecl, ToolRuleDecl,
};
use serde_json::Value;

pub fn str_of<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string `{key}`").into())
}

pub fn list_of(value: &Value, key: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let items = value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing list `{key}`"))?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("non-string in `{key}`").into())
        })
        .collect()
}

pub fn optional_string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub fn present<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|found| !found.is_null())
}

/// A declared boolean: `Bool` for a JSON boolean, `Other` for any other present value.
pub fn flag_of(value: &Value, key: &str) -> Option<Flag> {
    present(value, key).map(|found| match found {
        Value::Bool(on) => Flag::Bool(*on),
        _ => Flag::Other,
    })
}

/// A declared function. The capture encodes a JS function as `{ "__function": true }`.
pub fn callable_of(value: &Value, key: &str) -> Option<Callable> {
    present(value, key).map(|found| match found.get("__function") {
        Some(Value::Bool(true)) => Callable::Function,
        _ => Callable::Other,
    })
}

/// Reads one declaration as the original's `buildBoard` input. The board id is `id`, or `key` in
/// the seed cases; phases are an object keyed by phase, or a list of objects carrying `key`.
pub fn decl_from_json(value: &Value) -> Result<BoardDecl, Box<dyn Error>> {
    let id = value
        .get("id")
        .or_else(|| value.get("key"))
        .and_then(Value::as_str)
        .ok_or("missing board id")?;
    let phases = phases_of(value)?;
    let source_closed = match present(value, "sourceClosed") {
        None => None,
        Some(closed) => Some(SourceClosedDecl {
            completed: str_of(closed, "completed")?.to_owned(),
            canceled: str_of(closed, "canceled")?.to_owned(),
        }),
    };
    Ok(BoardDecl {
        id: id.to_owned(),
        name: optional_string(value, "name"),
        title: optional_string(value, "title"),
        description: optional_string(value, "description"),
        transition_policy: callable_of(value, "transitionPolicy"),
        initial_phase: str_of(value, "initialPhase")?.to_owned(),
        source_closed,
        phases,
        tools: tools_of(value),
        events: events_of(value),
    })
}

/// `tools`: each tool name maps to `{ onResult }`; any other key is kept as unknown.
pub fn tools_of(value: &Value) -> Option<Vec<ToolRuleDecl>> {
    let map = value.get("tools")?.as_object()?;
    Some(
        map.iter()
            .map(|(name, rule)| ToolRuleDecl {
                name: name.clone(),
                on_result: callable_of(rule, "onResult"),
                unknown_keys: rule
                    .as_object()
                    .is_some_and(|keys| keys.keys().any(|key| key != "onResult")),
            })
            .collect(),
    )
}

/// `events`: each integration maps event names to handlers; a non-object integration is `undefined`.
pub fn events_of(value: &Value) -> Option<Vec<EventRulesDecl>> {
    let map = value.get("events")?.as_object()?;
    Some(
        map.iter()
            .map(|(integration, handlers)| EventRulesDecl {
                integration: integration.clone(),
                handlers: handlers.as_object().map(|events| {
                    events
                        .iter()
                        .map(|(event, handler)| (event.clone(), handler_of(handler)))
                        .collect()
                }),
            })
            .collect(),
    )
}

pub fn handler_of(value: &Value) -> Option<Handler> {
    match value {
        Value::Null => Some(Handler::Null),
        Value::Object(_) if matches!(value.get("__function"), Some(Value::Bool(true))) => {
            Some(Handler::Function)
        }
        Value::Object(_) => Some(Handler::Other),
        _ => None,
    }
}

pub fn phases_of(value: &Value) -> Result<Vec<(String, PhaseDecl)>, Box<dyn Error>> {
    match value.get("phases").ok_or("missing phases")? {
        Value::Object(map) => map
            .iter()
            .map(|(key, phase)| Ok((key.clone(), phase_from_json(phase)?)))
            .collect(),
        Value::Array(items) => items
            .iter()
            .map(|phase| Ok((str_of(phase, "key")?.to_owned(), phase_from_json(phase)?)))
            .collect(),
        _ => Err("phases must be an object or a list".into()),
    }
}

/// An `exitTool` as declared: a string is the tool name, an object is read field by field, and any
/// other type is kept as unknown so the original's bad-form refusal applies.
pub fn exit_tool_of(value: &Value) -> Result<Option<ExitToolDecl>, Box<dyn Error>> {
    let Some(exit) = present(value, "exitTool") else {
        return Ok(None);
    };
    let decl = match exit {
        Value::String(id) => ExitToolDecl {
            id: id.clone(),
            ..ExitToolDecl::default()
        },
        Value::Object(map) => ExitToolDecl {
            id: map
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            auto_approve: flag_of(exit, "autoApprove"),
            auto_approve_when: present(exit, "autoApproveWhen").is_some(),
            unknown_keys: map
                .keys()
                .any(|key| !matches!(key.as_str(), "id" | "autoApprove" | "autoApproveWhen")),
        },
        _ => ExitToolDecl {
            unknown_keys: true,
            ..ExitToolDecl::default()
        },
    };
    Ok(Some(decl))
}

pub fn phase_from_json(value: &Value) -> Result<PhaseDecl, Box<dyn Error>> {
    let outcomes = match value.get("outcomes") {
        None => None,
        Some(list) => Some(
            list.as_array()
                .ok_or("outcomes must be a list")?
                .iter()
                .map(|outcome| {
                    Ok(OutcomeDecl {
                        key: str_of(outcome, "key")?.to_owned(),
                        label: optional_string(outcome, "label"),
                        to: str_of(outcome, "to")?.to_owned(),
                    })
                })
                .collect::<Result<Vec<_>, Box<dyn Error>>>()?,
        ),
    };
    Ok(PhaseDecl {
        name: optional_string(value, "name"),
        description: optional_string(value, "description"),
        title: optional_string(value, "title"),
        kind: str_of(value, "kind")?.to_owned(),
        next: optional_string(value, "next"),
        next_phases: if value.get("nextPhases").is_some() {
            list_of(value, "nextPhases")?
        } else {
            Vec::new()
        },
        role: optional_string(value, "role"),
        runner: value.get("runner").map(|runner| RunnerDecl {
            context: optional_string(runner, "context"),
            skill: optional_string(runner, "skill"),
            instructions: optional_string(runner, "instructions"),
            goal: runner.get("goal").map(|goal| GoalDecl {
                objective: optional_string(goal, "objective"),
                max_runs: goal.get("maxRuns").and_then(Value::as_f64),
            }),
        }),
        auto_start: flag_of(value, "autoStart"),
        auto_start_when: present(value, "autoStartWhen").is_some(),
        exit_tool: exit_tool_of(value)?,
        tools: value
            .get("tools")
            .map(|_| list_of(value, "tools"))
            .transpose()?,
        outcomes,
        on_enter: present(value, "onEnter").is_some(),
        on_exit: present(value, "onExit").is_some(),
    })
}
