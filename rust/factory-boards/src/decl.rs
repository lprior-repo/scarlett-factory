//! Board declarations as written, before validation. A value the original refuses by type (a
//! non-boolean flag, a non-function policy) is kept as `Other`, so the refusal can name it.

use serde_json::Value;

/// A declared boolean. `Other` is any non-boolean value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Bool(bool),
    Other,
}

/// A declared callable. `Other` is any non-function value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Callable {
    Function,
    Other,
}

/// A declared event handler. `Other` is any value that is neither a function nor `null`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handler {
    Function,
    Null,
    Other,
}

/// A `runner.goal` as declared. `max_runs` is the JS number; `None` when omitted.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GoalDecl {
    pub objective: Option<String>,
    pub max_runs: Option<f64>,
}

/// Runner fields a working phase may declare. `agentId` is not modelled (see rust/MAP.md).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunnerDecl {
    pub context: Option<String>,
    pub skill: Option<String>,
    pub instructions: Option<String>,
    pub goal: Option<GoalDecl>,
}

/// One board-level tool rule: `{ onResult }` under its tool name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolRuleDecl {
    pub name: String,
    /// `None` when `onResult` is missing.
    pub on_result: Option<Callable>,
    /// The rule declares a key besides `onResult`.
    pub unknown_keys: bool,
}

/// One integration's event handlers, in declaration order. `handlers` is `None` when the
/// integration is declared as `undefined`; an event whose handler is `undefined` is `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventRulesDecl {
    pub integration: String,
    pub handlers: Option<Vec<(String, Option<Handler>)>>,
}

/// One outcome a working phase lists. `label` is `None` when the declaration omits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeDecl {
    pub key: String,
    pub label: Option<String>,
    pub to: String,
}

/// An `exitTool` as declared. The string form `"tool"` is `{ id: "tool" }`; a non-string `id`
/// is `""`, which the identifier check refuses with the same message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExitToolDecl {
    pub id: String,
    pub auto_approve: Option<Flag>,
    /// `autoApproveWhen` condition, normalized and validated like `autoStartWhen`.
    pub auto_approve_when: Option<Value>,
    /// The object declares a key besides `id`, `autoApprove` and `autoApproveWhen`.
    pub unknown_keys: bool,
}

/// A phase declaration as written. `kind` is kept as text so invalid kinds are refused, not
/// silently mapped.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PhaseDecl {
    pub name: Option<String>,
    pub description: Option<String>,
    /// The deprecated `title`, read as `name` when `name` is absent.
    pub title: Option<String>,
    pub kind: String,
    /// The deprecated single `next`, which is also a transition target.
    pub next: Option<String>,
    pub next_phases: Vec<String>,
    /// The deprecated `role`, read as `runner.context` when that is absent.
    pub role: Option<String>,
    pub runner: Option<RunnerDecl>,
    pub auto_start: Option<Flag>,
    /// The card-facts rule group restricting this phase's automatic start.
    pub auto_start_when: Option<Value>,
    pub exit_tool: Option<ExitToolDecl>,
    pub tools: Option<Vec<String>>,
    pub outcomes: Option<Vec<OutcomeDecl>>,
    /// Ignored by Factory; declaring them only earns a warning.
    pub on_enter: bool,
    pub on_exit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceClosedDecl {
    pub completed: String,
    pub canceled: String,
}

/// A board declaration. Phases keep their declaration order, which the flow semantics depend on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardDecl {
    pub id: String,
    pub name: Option<String>,
    /// The deprecated `title`, read as `name` when `name` is absent.
    pub title: Option<String>,
    pub transition_policy: Option<Callable>,
    pub initial_phase: String,
    pub source_closed: Option<SourceClosedDecl>,
    pub phases: Vec<(String, PhaseDecl)>,
    pub description: Option<String>,
    pub tools: Option<Vec<ToolRuleDecl>>,
    pub events: Option<Vec<EventRulesDecl>>,
}
