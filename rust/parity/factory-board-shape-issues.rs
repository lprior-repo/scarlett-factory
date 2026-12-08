//! The message the original's boards API refuses a board create with when the body fails its zod
//! schema, plus the superRefine message that follows it (boards/stored-board.js).
//!
//! `issueMessage` (boards/board-writes.js) joins zod's issues with "; ", prefixing each with its
//! dotted path. The walk follows `storedBoardInputSchema` and `storedPhaseInputSchema` in
//! factory-contract: fields in schema order, nested values before the object's unrecognized keys,
//! which keep insertion order. The superRefine only runs when no type or option issue aborted the
//! board, and its message is the compiler's first error (`first_error`). Anything this module
//! cannot reproduce is `Unported`, so the caller keeps delegating.

use std::borrow::Cow;
use std::fmt::Display;

use serde_json::{Map, Value};

use super::factory_board_compile_errors::{KINDS, PHASE_TOOLS, Problem, first_error};
use super::factory_intake_board_compile::valid_group;
use super::factory_js_text::json_type;

pub(super) enum Shape {
    /// No schema or compile issue: the body may go on to the create path.
    Clean,
    /// The original refuses the body with `invalid_board` and this message.
    Refused(String),
    /// Issues this module does not reproduce; the caller keeps delegating.
    Unported,
}

const BOARD_KEYS: &[&str] = &["key", "name", "description", "phases"];
const PHASE_KEYS: &[&str] = &[
    "key",
    "name",
    "description",
    "kind",
    "runner",
    "nextPhases",
    "autoStart",
    "autoStartWhen",
    "exitTool",
    "tools",
    "outcomes",
];
const RUNNER_KEYS: &[&str] = &["skill", "context", "instructions", "goal"];
const GOAL_KEYS: &[&str] = &["objective", "maxRuns"];
const EXIT_TOOL_KEYS: &[&str] = &["id", "autoApprove", "autoApproveWhen"];
const OUTCOME_KEYS: &[&str] = &["key", "label", "to"];

/// Checks a board create body the way the original validates it before compiling the board.
pub(super) fn check(input: &Value) -> Shape {
    let mut walk = Walk::default();
    walk.board(input);
    if walk.unported {
        return Shape::Unported;
    }
    if walk.aborting {
        return Shape::Refused(walk.message());
    }
    match first_error(&compile_input(input)) {
        Problem::Unported => Shape::Unported,
        Problem::Valid if walk.issues.is_empty() => Shape::Clean,
        Problem::Valid => Shape::Refused(walk.message()),
        Problem::Message(message) => {
            walk.issues.push(message);
            Shape::Refused(walk.message())
        }
    }
}

/// zod's strict parse drops an unrecognized `runner.agentId` before `superRefine` compiles the
/// board, so the compiler never sees it; the key is reported only as an unrecognized key.
fn compile_input(input: &Value) -> Cow<'_, Value> {
    let has_agent = input
        .get("phases")
        .and_then(Value::as_array)
        .is_some_and(|phases| {
            phases.iter().any(|phase| {
                phase
                    .get("runner")
                    .and_then(Value::as_object)
                    .is_some_and(|runner| runner.contains_key("agentId"))
            })
        });
    if !has_agent {
        return Cow::Borrowed(input);
    }
    let mut stripped = input.clone();
    for phase in stripped
        .get_mut("phases")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(runner) = phase.get_mut("runner").and_then(Value::as_object_mut) {
            runner.remove("agentId");
        }
    }
    Cow::Owned(stripped)
}

#[derive(Clone, Copy)]
enum Kind {
    Str,
    Num,
    Bool,
    Arr,
    Obj,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Str => "string",
            Kind::Num => "number",
            Kind::Bool => "boolean",
            Kind::Arr => "array",
            Kind::Obj => "object",
        }
    }

    fn matches(self, value: &Value) -> bool {
        match self {
            Kind::Str => value.is_string(),
            Kind::Num => value.is_number(),
            Kind::Bool => value.is_boolean(),
            Kind::Arr => value.is_array(),
            Kind::Obj => value.is_object(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Presence {
    /// `z.x()`: `undefined` and `null` are both invalid.
    Required,
    /// `z.x().optional()`: `undefined` is accepted, `null` is not.
    Optional,
    /// `z.x().nullish()`: `undefined` and `null` are both accepted.
    Nullish,
}

#[derive(Default)]
struct Walk {
    issues: Vec<String>,
    /// A type or option issue. zod skips superRefine once one is present.
    aborting: bool,
    unported: bool,
}

impl Walk {
    fn message(&self) -> String {
        self.issues.join("; ")
    }

    fn issue(&mut self, path: &str, message: String, aborting: bool) {
        self.aborting |= aborting;
        self.issues.push(if path.is_empty() {
            message
        } else {
            format!("{path}: {message}")
        });
    }

    fn expected(&mut self, path: &str, kind: Kind, received: Option<&Value>) {
        let message = format!(
            "Invalid input: expected {}, received {}",
            kind.name(),
            json_type(received)
        );
        self.issue(path, message, true);
    }

    fn options(&mut self, path: &str, options: &[&str]) {
        let list = options
            .iter()
            .map(|option| format!("\"{option}\""))
            .collect::<Vec<_>>()
            .join("|");
        self.issue(
            path,
            format!("Invalid option: expected one of {list}"),
            true,
        );
    }

    /// A field of `kind` under `presence`: its value when the nested checks still apply, otherwise
    /// `None` after any issue has been recorded.
    fn field<'a>(
        &mut self,
        path: &str,
        object: &'a Map<String, Value>,
        key: &str,
        kind: Kind,
        presence: Presence,
    ) -> Option<&'a Value> {
        let value = object.get(key);
        match (value, presence) {
            (None, Presence::Optional | Presence::Nullish)
            | (Some(Value::Null), Presence::Nullish) => None,
            (Some(value), _) if kind.matches(value) => Some(value),
            _ => {
                self.expected(&join(path, key), kind, value);
                None
            }
        }
    }

    fn object_field<'a>(
        &mut self,
        path: &str,
        object: &'a Map<String, Value>,
        key: &str,
        presence: Presence,
    ) -> Option<&'a Map<String, Value>> {
        self.field(path, object, key, Kind::Obj, presence)
            .and_then(Value::as_object)
    }

    fn array_field<'a>(
        &mut self,
        path: &str,
        object: &'a Map<String, Value>,
        key: &str,
        presence: Presence,
    ) -> Option<&'a [Value]> {
        self.field(path, object, key, Kind::Arr, presence)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
    }

    fn elements(&mut self, path: &str, items: &[Value], kind: Kind) {
        for (index, item) in items.iter().enumerate() {
            if !kind.matches(item) {
                self.expected(&join(path, index), kind, Some(item));
            }
        }
    }

    /// `z.object(...).strict()`: keys outside `known`, in insertion order.
    fn unrecognized(&mut self, path: &str, object: &Map<String, Value>, known: &[&str]) {
        let unknown: Vec<&String> = object
            .keys()
            .filter(|key| !known.contains(&key.as_str()))
            .collect();
        if unknown.is_empty() {
            return;
        }
        let names = unknown
            .iter()
            .map(|key| format!("\"{key}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let label = if unknown.len() == 1 { "key" } else { "keys" };
        self.issue(path, format!("Unrecognized {label}: {names}"), false);
    }

    /// A rule group that is not a valid group is not reproduced here; the caller delegates.
    fn rule_group(&mut self, group: &Value) {
        if !valid_group(group, 1) {
            self.unported = true;
        }
    }

    fn board(&mut self, input: &Value) {
        let Some(object) = input.as_object() else {
            return self.expected("", Kind::Obj, Some(input));
        };
        self.field("", object, "key", Kind::Str, Presence::Required);
        self.field("", object, "name", Kind::Str, Presence::Required);
        self.field("", object, "description", Kind::Str, Presence::Nullish);
        if let Some(phases) = self.array_field("", object, "phases", Presence::Required) {
            if phases.is_empty() {
                self.issue(
                    "phases",
                    "A board must define at least one phase.".to_owned(),
                    false,
                );
            }
            for (index, phase) in phases.iter().enumerate() {
                self.phase(&join("phases", index), phase);
            }
        }
        self.unrecognized("", object, BOARD_KEYS);
    }

    fn phase(&mut self, path: &str, value: &Value) {
        let Some(object) = value.as_object() else {
            return self.expected(path, Kind::Obj, Some(value));
        };
        self.field(path, object, "key", Kind::Str, Presence::Required);
        self.field(path, object, "name", Kind::Str, Presence::Required);
        self.field(path, object, "description", Kind::Str, Presence::Nullish);
        match object.get("kind") {
            Some(Value::String(kind)) if KINDS.contains(&kind.as_str()) => {}
            _ => self.options(&join(path, "kind"), &KINDS),
        }
        if let Some(runner) = self.object_field(path, object, "runner", Presence::Nullish) {
            self.runner(&join(path, "runner"), runner);
        }
        if let Some(next) = self.array_field(path, object, "nextPhases", Presence::Nullish) {
            self.elements(&join(path, "nextPhases"), next, Kind::Str);
        }
        self.field(path, object, "autoStart", Kind::Bool, Presence::Optional);
        if let Some(group) = object.get("autoStartWhen").filter(|group| !group.is_null()) {
            self.rule_group(group);
        }
        if let Some(exit_tool) = self.object_field(path, object, "exitTool", Presence::Nullish) {
            self.exit_tool(&join(path, "exitTool"), exit_tool);
        }
        if let Some(tools) = self.array_field(path, object, "tools", Presence::Nullish) {
            let tools_path = join(path, "tools");
            for (index, tool) in tools.iter().enumerate() {
                let known = tool
                    .as_str()
                    .is_some_and(|tool| PHASE_TOOLS.contains(&tool));
                if !known {
                    self.options(&join(&tools_path, index), &PHASE_TOOLS);
                }
            }
        }
        if let Some(outcomes) = self.array_field(path, object, "outcomes", Presence::Nullish) {
            let outcomes_path = join(path, "outcomes");
            for (index, outcome) in outcomes.iter().enumerate() {
                self.outcome(&join(&outcomes_path, index), outcome);
            }
        }
        self.unrecognized(path, object, PHASE_KEYS);
    }

    fn runner(&mut self, path: &str, object: &Map<String, Value>) {
        for key in ["skill", "context", "instructions"] {
            self.field(path, object, key, Kind::Str, Presence::Optional);
        }
        if let Some(goal) = self.object_field(path, object, "goal", Presence::Optional) {
            self.goal(&join(path, "goal"), goal);
        }
        self.unrecognized(path, object, RUNNER_KEYS);
    }

    fn goal(&mut self, path: &str, object: &Map<String, Value>) {
        self.field(path, object, "objective", Kind::Str, Presence::Required);
        self.field(path, object, "maxRuns", Kind::Num, Presence::Optional);
        self.unrecognized(path, object, GOAL_KEYS);
    }

    fn exit_tool(&mut self, path: &str, object: &Map<String, Value>) {
        self.field(path, object, "id", Kind::Str, Presence::Required);
        self.field(path, object, "autoApprove", Kind::Bool, Presence::Optional);
        if let Some(group) = object.get("autoApproveWhen") {
            self.rule_group(group);
        }
        self.unrecognized(path, object, EXIT_TOOL_KEYS);
    }

    fn outcome(&mut self, path: &str, value: &Value) {
        let Some(object) = value.as_object() else {
            return self.expected(path, Kind::Obj, Some(value));
        };
        for key in ["key", "label", "to"] {
            self.field(path, object, key, Kind::Str, Presence::Required);
        }
        self.unrecognized(path, object, OUTCOME_KEYS);
    }
}

fn join(path: &str, segment: impl Display) -> String {
    if path.is_empty() {
        segment.to_string()
    } else {
        format!("{path}.{segment}")
    }
}
