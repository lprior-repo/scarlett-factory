use serde::Serialize;

use scarlett_core::board_engine::intake_routes::IntakeRoute;
use scarlett_core::board_engine::rule_eval::{FailedCondition, };

use crate::boards::board::Board;
use crate::boards::intake_order::Winner;
use crate::boards::registry::Registry;

#[derive(Debug, Clone, PartialEq)]
pub struct ClosedIssue {
    pub phase: Option<String>,
    pub has_pull_request: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct EventRouting<'a> {
    pub routes: &'a [IntakeRoute],
    pub registry: &'a Registry,
    pub board: &'a Board,
    pub carries_pull_request: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum EventOutcome {
    Disabled,
    Skipped { reason: String },
    NoMatch { failed: Vec<FailedCondition> },
    Lost { to: Winner },
    Took,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventRuleTrace {
    pub route_id: String,
    pub name: Option<String>,
    #[serde(flatten)]
    pub outcome: EventOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    pub stage: Option<String>,
}
