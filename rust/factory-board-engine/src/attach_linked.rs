//! `#attachLinkedItem` admit gate for an `attachTo` pull request (`dispatcher.js`): the pull request's
//! source attaches to an existing card when the card is open, is not itself a pull request, and its
//! board has a pull request review phase. The attached card then stays where it is: admission
//! carries no phase, so no move is requested.

use serde_json::Value;

use crate::board::Board;
use crate::factory_contract::is_pull_request_card;

/// The phase whose working runner grants `factory_review_source` (`boards/semantics.js` `boardFlow`).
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

/// Whether the card admits an attached pull request: the card's admit callback in the dispatcher.
/// `board` is the card's own board (`None` when the registry lacks it), `terminal` is
/// `isTerminalWorkItem`, and `card_source` is `workItemSource(card.externalSource)`.
pub fn attach_admits(board: Option<&Board>, card_source: &str, terminal: bool) -> bool {
    !terminal
        && !is_pull_request_card(&serde_json::json!({ "source": card_source }))
        && board.is_some_and(|board| pull_request_review_phase(board).is_some())
}
