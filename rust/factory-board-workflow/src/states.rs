//! Pure derivations of a card's run state from the moves the engine observes.
//! The reducers live in `mastra-contracts`; this module gathers their inputs
//! from the work item and board, as the original did.

use mastra_contracts::factory_board_run::{
    Actor, InvokeSkill, MoveInput, RunState, WorkKind, after_move,
};
use serde_json::Value;

use crate::board::Board;
use crate::ports::AutoStart;

/// What the transition service answered for a move.
pub struct MoveFacts<'a> {
    pub transition_id: &'a str,
    pub accepted: bool,
    pub invoke_skill: InvokeSkill,
    /// The accepted move's raw `invokeSkill` decision, passed to `AutoStart`.
    pub run_decision: Option<&'a Value>,
}

/// The move's run state for a card now sitting in `item.stages[0]`.
/// `None` when the card, its phase, or the phase kind is unknown.
pub fn state_after_move(
    previous: &RunState,
    item: &Value,
    board: &Board,
    actor: Actor,
    facts: &MoveFacts<'_>,
    auto: &dyn AutoStart,
) -> Result<Option<RunState>, String> {
    let Some(phase) = item
        .get("stages")
        .and_then(Value::as_array)
        .and_then(|stages| stages.first())
        .and_then(Value::as_str)
    else {
        return Ok(None);
    };
    let board_id = item.get("board").and_then(Value::as_str).unwrap_or("work");
    let Some(kind) = board.phase_kind(phase) else {
        return Ok(None);
    };
    let autonomy_armed = item.get("autonomyArmedAt").is_some_and(|v| !v.is_null());
    // The reducer reads the auto-start answer only for an untrusted-free accepted
    // working move by a non-human actor with autonomy unarmed; ask only then.
    let needs_auto = kind == WorkKind::Working
        && matches!(
            facts.invoke_skill,
            InvokeSkill::Yes {
                untrusted_pull_request_event: false
            }
        )
        && actor == Actor::Other
        && !autonomy_armed;
    let starts_in_auto_phase = match facts.run_decision {
        Some(run) if needs_auto => auto.starts_in_auto_phase(board, item, run)?,
        _ => false,
    };
    Ok(Some(after_move(
        previous,
        MoveInput {
            phase,
            board: board_id,
            kind,
            actor,
            transition_id: facts.transition_id,
            accepted: facts.accepted,
            invoke_skill: facts.invoke_skill,
            autonomy_armed,
            starts_in_auto_phase,
        },
    )))
}
