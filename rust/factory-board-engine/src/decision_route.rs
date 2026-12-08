//! Pure shaping of one rule decision in `DispatcherEngine#executeDecision` (`dist/rules/dispatcher.js`):
//! the causal chain the decision's effects carry forward, and which effect branch the decision selects.
//! Effects (storage, sessions, folding pending updates) stay with the dispatcher; this module decides
//! only what the shipped switch would do.

use mastra_contracts::factory_contract_events::is_update_event;
use serde::{Deserialize, Serialize};

/// `executeDecision` throws once the extended chain holds more than this many links.
pub const MAX_CAUSAL_DEPTH: usize = 8;

/// One link of a card's causal chain, as the dispatcher stores it: `{ingressId, decisionType}`.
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

/// `[...chain, {ingressId, decisionType}]`, refused past `MAX_CAUSAL_DEPTH`.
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

/// The decision fields the switch reads, reduced to what selects a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionShape<'a> {
    /// `transition`; `event_type` is `decision.event?.type`.
    Transition {
        event_type: Option<&'a str>,
    },
    /// `routeEvent`; its event is required by validation.
    RouteEvent {
        event_type: &'a str,
    },
    UpsertLinkedWorkItem,
    InvokeSkill,
    /// Any other type: the switch has no case, so nothing runs after the depth check.
    Unhandled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionRoute {
    /// `transition` with an event: route that event with the decision attached.
    RouteTransitionEvent,
    /// `transition` without an event: apply the state transition directly.
    ApplyTransition,
    /// `routeEvent` with an update event: fold pending updates, then route the combined event if any.
    FoldUpdatesThenRoute,
    /// `routeEvent` with any other event: route it directly.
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
