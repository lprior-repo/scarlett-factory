use crate::boards::{Board, resume_landing_phase};
use scarlett_core::board_engine::card_facts::{CardFactsError, card_rule_facts};
use scarlett_core::board_engine::factory_contract::has_pull_request;
use scarlett_core::board_engine::intake_routes::IntakeRoute;
use scarlett_core::board_engine::requested_decision::RequestedDecision;
use serde_json::{Value, json};

pub const INTAKE_ROUTE_METADATA_KEY: &str = "intakeRouteId";

pub fn route_id_of(existing: &Value) -> Option<&str> {
    existing
        .get("metadata")?
        .get(INTAKE_ROUTE_METADATA_KEY)?
        .as_str()
}

pub fn route_phase<'a>(
    routes: &'a [(String, IntakeRoute)],
    route_id: &str,
    board_id: &str,
) -> Option<&'a str> {
    routes
        .iter()
        .find(|(id, route)| id == route_id && route.enabled && route.target.board_key == board_id)
        .and_then(|(_, route)| route.target.phase_key.as_deref())
}

pub fn resume_routed_card(
    decision: RequestedDecision,
    existing: &Value,
    board: &Board,
    route_id: &str,
    route_phase: Option<&str>,
) -> Result<RequestedDecision, CardFactsError> {
    let facts = if existing.is_object() {
        card_rule_facts(existing)?
    } else {
        serde_json::Map::new()
    };
    let source_kind = facts.get("source.kind").and_then(Value::as_str);
    let stage = resume_landing_phase(board, route_phase, source_kind, has_pull_request(existing));
    let mut metadata = decision.metadata.clone().unwrap_or_default();
    metadata.insert(INTAKE_ROUTE_METADATA_KEY.to_owned(), json!(route_id));
    Ok(RequestedDecision {
        board: board.id().to_owned(),
        stage: stage.to_owned(),
        metadata: Some(metadata),
        ..decision
    })
}
