//! `#resumeRoutedCard` (`rules/dispatcher.js`): a filing decision that finds a card an intake route
//! already placed resumes the card into the route's phase on the card's own board. Routes are not
//! re-run, so an edit cannot send the card to a board it isn't on. The route listing and the board
//! registry stay with the caller, which lists routes only for a routed card on a known board.

use factory_board_engine::card_facts::card_rule_facts;
use factory_board_engine::factory_contract::has_pull_request;
use factory_board_engine::intake_routes::IntakeRoute;
use factory_board_engine::requested_decision::RequestedDecision;
use factory_boards::{Board, resume_landing_phase};
use serde_json::{Value, json};

/// The metadata key an intake route writes its id under (`INTAKE_ROUTE_METADATA_KEY`).
pub const INTAKE_ROUTE_METADATA_KEY: &str = "intakeRouteId";

/// The route id a card's metadata names, when it was placed by an intake route (`placedByIntakeRoute`).
pub fn route_id_of(existing: &Value) -> Option<&str> {
    existing
        .get("metadata")?
        .get(INTAKE_ROUTE_METADATA_KEY)?
        .as_str()
}

/// The phase of the route `route_id` when it is enabled and targets `board_id`. `None` when no
/// such route is listed, or it names no phase: the card then lands in the board's first phase.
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

/// The decision a retry resumes a routed card with: the card's board, the stage the route's phase
/// resumes into, and the route id kept in the metadata.
pub fn resume_routed_card(
    decision: RequestedDecision,
    existing: &Value,
    board: &Board,
    route_id: &str,
    route_phase: Option<&str>,
) -> RequestedDecision {
    let facts = existing
        .as_object()
        .map_or_else(serde_json::Map::new, card_rule_facts);
    let source_kind = facts.get("source.kind").and_then(Value::as_str);
    let stage = resume_landing_phase(board, route_phase, source_kind, has_pull_request(existing));
    let mut metadata = decision.metadata.clone().unwrap_or_default();
    metadata.insert(INTAKE_ROUTE_METADATA_KEY.to_owned(), json!(route_id));
    RequestedDecision {
        board: board.id().to_owned(),
        stage: stage.to_owned(),
        metadata: Some(metadata),
        ..decision
    }
}
