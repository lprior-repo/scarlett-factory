//! Run state for a card, driven by move requests answered by the transition service.

use mastra_contracts::factory_board_run::{InvokeSkill, RunState, board_run_id, description};
use serde_json::{Map, Value};

use crate::ports::{AutoStart, Boards, MoveRequest, RunStore, Transitions, WorkItems};
use crate::states::{MoveFacts, state_after_move};

/// Sends a card's move through the transition service and records its run state.
pub struct Engine<'a> {
    pub work_items: &'a dyn WorkItems,
    pub boards: &'a dyn Boards,
    pub transitions: &'a dyn Transitions,
    pub store: &'a dyn RunStore,
    pub auto_start: &'a dyn AutoStart,
}

impl Engine<'_> {
    /// Answer a move: the transition result, plus the run state it leaves behind.
    /// A card that exists but has no run gets one started (empty payload) before
    /// the transition, as the original's ask did; a transition error leaves it so.
    pub fn request_move(&self, request: &MoveRequest) -> Result<Value, String> {
        let run_id = board_run_id(&request.work_item_id);
        if self
            .work_items
            .get(&request.org_id, &request.work_item_id)?
            .is_none()
        {
            return self.transitions.transition(request);
        }
        if self.store.get(&run_id)?.is_none() {
            self.store.put(&run_id, Value::Object(Map::new()))?;
        }
        let result = self.transitions.transition(request)?;
        // A state error after an answered move is swallowed: the move stands.
        if let Ok(Some(next)) = self.move_state(request, &run_id, &result) {
            self.store.put(&run_id, to_payload(&next)?)?;
        }
        Ok(result)
    }

    fn move_state(
        &self,
        request: &MoveRequest,
        run_id: &str,
        result: &Value,
    ) -> Result<Option<RunState>, String> {
        let Some(item) = self
            .work_items
            .get(&request.org_id, &request.work_item_id)?
        else {
            return Ok(None);
        };
        let board_id = item.get("board").and_then(Value::as_str).unwrap_or("work");
        let Some(board) =
            self.boards
                .board(&request.org_id, &request.factory_project_id, board_id)?
        else {
            return Ok(None);
        };
        let accepted = result.get("status").and_then(Value::as_str) == Some("accepted");
        let transition_id = result
            .get("transitionId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let run_decision = accepted
            .then(|| {
                result
                    .get("decisions")
                    .and_then(Value::as_array)
                    .and_then(|decisions| {
                        decisions
                            .iter()
                            .find(|d| d.get("type").and_then(Value::as_str) == Some("invokeSkill"))
                    })
            })
            .flatten();
        let invoke_skill = match run_decision {
            Some(decision) => InvokeSkill::Yes {
                untrusted_pull_request_event: decision
                    .get("untrustedPullRequestEvent")
                    .and_then(Value::as_bool)
                    == Some(true),
            },
            None => InvokeSkill::No,
        };
        let previous = self.load(run_id)?;
        let facts = MoveFacts {
            transition_id,
            accepted,
            invoke_skill,
            run_decision,
        };
        state_after_move(
            &previous,
            &item,
            &board,
            request.actor,
            &facts,
            self.auto_start,
        )
    }

    /// The card's run state as the card reports it, or `None` without a run.
    pub fn describe(&self, work_item_id: &str) -> Result<Option<Value>, String> {
        let state = self.load(&board_run_id(work_item_id))?;
        description(&state)
            .map(|state| to_payload(&state))
            .transpose()
    }

    fn load(&self, run_id: &str) -> Result<RunState, String> {
        match self.store.get(run_id)? {
            Some(payload) => serde_json::from_value(payload).map_err(|e| e.to_string()),
            None => Ok(RunState::default()),
        }
    }
}

fn to_payload(state: &RunState) -> Result<Value, String> {
    serde_json::to_value(state).map_err(|e| e.to_string())
}
