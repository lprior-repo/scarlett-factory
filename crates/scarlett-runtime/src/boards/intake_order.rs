use serde::Serialize;

use scarlett_core::board_engine::rule_eval::{
    FailedCondition, };


#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Resolution {
    Placed {
        board: String,
        phase: String,
        #[serde(rename = "routeId")]
        route_id: Option<String>,
    },
    NotRouted {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Winner {
    pub board_key: String,
    pub route_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RuleOutcome {
    Disabled,
    Skipped { reason: String },
    NoMatch { failed: Vec<FailedCondition> },
    PhaseRefuses,
    Lost { to: Winner },
    Took,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub compared: usize,
    pub differing: usize,
    pub not_routed: usize,
}
