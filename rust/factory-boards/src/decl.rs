//! Board declarations as written, before validation. A value the original refuses by type (a
//! non-boolean flag, a non-function policy) is kept as `Other`, so the refusal can name it.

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

/// Runner fields a working phase may declare. Only `context` is modelled (see rust/MAP.md).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunnerDecl {
    pub context: Option<String>,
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
    /// `autoApproveWhen` is declared. Its rule group is not validated (see rust/MAP.md).
    pub auto_approve_when: bool,
    /// The object declares a key besides `id`, `autoApprove` and `autoApproveWhen`.
    pub unknown_keys: bool,
}

/// A phase declaration as written. `kind` is kept as text so invalid kinds are refused, not
/// silently mapped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhaseDecl {
    pub name: Option<String>,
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
    /// `autoStartWhen` is declared. Its rule group is not validated (see rust/MAP.md).
    pub auto_start_when: bool,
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

/// A board-level tool rule as written: `{ onResult }` and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRuleDecl {
    pub name: String,
    /// The rule object has keys besides `onResult`.
    pub extra_keys: bool,
    pub on_result: Callable,
}

/// A board declaration. Phases keep their declaration order, which the flow semantics depend on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardDecl {
    pub id: String,
    pub name: Option<String>,
    /// The deprecated `title`, read as `name` when `name` is absent.
    pub title: Option<String>,
    pub transition_policy: Option<Callable>,
    pub initial_phase: String,
    pub source_closed: Option<SourceClosedDecl>,
    pub phases: Vec<(String, PhaseDecl)>,
    /// Board-level tool rules, in declaration order. Empty when the board declares none.
    pub tools: Vec<ToolRuleDecl>,
}
