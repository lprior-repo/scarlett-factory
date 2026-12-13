use mastra_contracts::factory_contract_events::is_update_event;
use serde::{Deserialize, Serialize};

pub const MAX_CAUSAL_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainLink {
    pub ingress_id: String,
    pub decision_type: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CausalDepthExceeded;

impl std::fmt::Display for CausalDepthExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Factory rule causal depth exceeded.")
    }
}

impl std::error::Error for CausalDepthExceeded {}

pub fn extend_causal_chain(
    chain: &[ChainLink],
    ingress_id: &str,
    decision_type: &str,
) -> Result<Vec<ChainLink>, CausalDepthExceeded> {
    if chain.len() + 1 > MAX_CAUSAL_DEPTH {
        return Err(CausalDepthExceeded);
    }
    let mut next = Vec::with_capacity(chain.len() + 1);
    next.extend_from_slice(chain);
    next.push(ChainLink {
        ingress_id: ingress_id.to_owned(),
        decision_type: decision_type.to_owned(),
    });
    Ok(next)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionShape<'a> {
    Transition { event_type: Option<&'a str> },
    RouteEvent { event_type: &'a str },
    UpsertLinkedWorkItem,
    InvokeSkill,
    Unhandled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionRoute {
    RouteTransitionEvent,
    ApplyTransition,
    FoldUpdatesThenRoute,
    RouteEvent,
    UpsertLinkedItem,
    InvokeSkill,
    Unhandled,
}

pub fn decision_route(shape: DecisionShape<'_>) -> DecisionRoute {
    match shape {
        DecisionShape::Transition {
            event_type: Some(_),
        } => DecisionRoute::RouteTransitionEvent,
        DecisionShape::Transition { event_type: None } => DecisionRoute::ApplyTransition,
        DecisionShape::RouteEvent { event_type } if is_update_event(event_type) => {
            DecisionRoute::FoldUpdatesThenRoute
        }
        DecisionShape::RouteEvent { .. } => DecisionRoute::RouteEvent,
        DecisionShape::UpsertLinkedWorkItem => DecisionRoute::UpsertLinkedItem,
        DecisionShape::InvokeSkill => DecisionRoute::InvokeSkill,
        DecisionShape::Unhandled => DecisionRoute::Unhandled,
    }
}
