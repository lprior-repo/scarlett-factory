use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Flag {
    Bool(bool),
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Callable {
    Function,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handler {
    Function,
    Null,
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalDecl {
    pub objective: Option<String>,
    pub max_runs: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerDecl {
    pub context: Option<String>,
    pub skill: Option<String>,
    pub instructions: Option<String>,
    pub goal: Option<GoalDecl>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolRuleDecl {
    pub name: String,
    pub on_result: Option<Callable>,
    pub unknown_keys: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventRulesDecl {
    pub integration: String,
    pub handlers: Option<Vec<(String, Option<Handler>)>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeDecl {
    pub key: String,
    pub label: Option<String>,
    pub to: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExitToolDecl {
    pub id: String,
    pub auto_approve: Option<Flag>,
    pub auto_approve_when: Option<Value>,
    #[serde(skip)]
    pub unknown_keys: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PhaseDecl {
    pub name: Option<String>,
    pub description: Option<String>,
    pub title: Option<String>,
    pub kind: String,
    pub next: Option<String>,
    pub next_phases: Vec<String>,
    pub role: Option<String>,
    pub runner: Option<RunnerDecl>,
    pub auto_start: Option<Flag>,
    pub auto_start_when: Option<Value>,
    pub exit_tool: Option<ExitToolDecl>,
    pub tools: Option<Vec<String>>,
    pub outcomes: Option<Vec<OutcomeDecl>>,
    pub on_enter: bool,
    pub on_exit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceClosedDecl {
    pub completed: String,
    pub canceled: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardDecl {
    pub id: String,
    pub name: Option<String>,
    pub title: Option<String>,
    pub transition_policy: Option<Callable>,
    pub initial_phase: String,
    pub source_closed: Option<SourceClosedDecl>,
    pub phases: Vec<(String, PhaseDecl)>,
    pub description: Option<String>,
    pub tools: Option<Vec<ToolRuleDecl>>,
    pub events: Option<Vec<EventRulesDecl>>,
}
