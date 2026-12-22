use serde_json::Value;

use crate::board_engine::board::Board;
use crate::board_engine::factory_contract::is_pull_request_card;

pub fn pull_request_review_phase(board: &Board) -> Option<&str> {
    board
        .phases()
        .iter()
        .find(|(_, phase)| grants_review_tool(phase, "factory_review_source"))
        .map(|(key, _)| key.as_str())
}

fn grants_review_tool(phase: &Value, tool: &str) -> bool {
    phase.get("kind").and_then(Value::as_str) == Some("working")
        && phase
            .get("runner")
            .and_then(|runner| runner.get("context"))
            .and_then(Value::as_str)
            == Some("review")
        && phase
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| tools.iter().any(|granted| granted.as_str() == Some(tool)))
}

pub fn attach_admits(board: Option<&Board>, card_source: &str, terminal: bool) -> bool {
    !terminal
        && !is_pull_request_card(&serde_json::json!({ "source": card_source }))
        && board.is_some_and(|board| pull_request_review_phase(board).is_some())
}
