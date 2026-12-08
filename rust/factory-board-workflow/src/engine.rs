//! Run state for a card, driven by move requests answered by the transition service.

use mastra_contracts::factory_board_run::{
    CardRunState, InvokeSkill, PauseInput, PhaseOutcome, RunAgain, RunEndInput, RunState, WorkKind,
    after_run_end, after_run_pause, board_run_id, description,
};
use mastra_contracts::factory_phase_outcomes::pending_phase_outcome;
use serde_json::{Map, Value};

use crate::ports::{
    AutoStart, Boards, MoveRequest, PhaseOutcomes, RunEnd, RunPause, RunStore, Transitions,
    WorkItems,
};
use crate::states::{MoveFacts, state_after_move};

/// Sends a card's move through the transition service and records its run state.
pub struct Engine<'a> {
    pub work_items: &'a dyn WorkItems,
    pub boards: &'a dyn Boards,
    pub transitions: &'a dyn Transitions,
    pub store: &'a dyn RunStore,
    pub auto_start: &'a dyn AutoStart,
    pub outcomes: &'a dyn PhaseOutcomes,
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
        self.ensure_run(&run_id)?;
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
            .then(|| Self::invoke_skill_decision(result))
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

    /// The `invokeSkill` decision an accepted move carries, if any.
    fn invoke_skill_decision(result: &Value) -> Option<&Value> {
        result
            .get("decisions")
            .and_then(Value::as_array)
            .and_then(|decisions| {
                decisions
                    .iter()
                    .find(|d| d.get("type").and_then(Value::as_str) == Some("invokeSkill"))
            })
    }

    /// Tells the card's run that a session run of it ended. Returns whether a phase
    /// outcome moved the card. A card that is gone gets no run and no write.
    pub fn run_ended(&self, end: &RunEnd) -> Result<bool, String> {
        let Some(item) = self.work_items.get(&end.org_id, &end.work_item_id)? else {
            return Ok(false);
        };
        let run_id = board_run_id(&end.work_item_id);
        self.ensure_run(&run_id)?;
        let previous = self.load(&run_id)?;
        let Some(next) = self.state_after_run_end(end, &item, &previous)? else {
            return Ok(false);
        };
        let outcome_pending =
            next.state == Some(CardRunState::Running) && next.last_outcome.is_some();
        self.store.put(&run_id, to_payload(&next)?)?;
        if !outcome_pending {
            return Ok(false);
        }
        self.outcomes.apply(end, self)
    }

    /// Tells the card's run that its session stopped for a person's answer.
    pub fn run_paused(&self, pause: &RunPause) -> Result<(), String> {
        let Some(item) = self.work_items.get(&pause.org_id, &pause.work_item_id)? else {
            return Ok(());
        };
        let Some(phase) = single_stage(&item) else {
            return Ok(());
        };
        let run_id = board_run_id(&pause.work_item_id);
        self.ensure_run(&run_id)?;
        let previous = self.load(&run_id)?;
        let board_id = board_id_of(&item);
        let Some(board) = self
            .boards
            .board(&pause.org_id, &pause.factory_project_id, board_id)?
        else {
            return Ok(());
        };
        let Some(kind) = board.phase_kind(phase) else {
            return Ok(());
        };
        let input = PauseInput {
            phase,
            board: board_id,
            current_phase: phase,
            current_board: board_id,
            kind,
            role_matches: board.role_for_phase(phase) == Some(pause.role.as_str()),
        };
        if let Some(next) = after_run_pause(&previous, input) {
            self.store.put(&run_id, to_payload(&next)?)?;
        }
        Ok(())
    }

    /// Ends the run of a card that was deleted.
    pub fn card_deleted(&self, work_item_id: &str) -> Result<(), String> {
        self.store.delete(&board_run_id(work_item_id))
    }

    fn ensure_run(&self, run_id: &str) -> Result<(), String> {
        if self.store.get(run_id)?.is_none() {
            self.store.put(run_id, Value::Object(Map::new()))?;
        }
        Ok(())
    }

    fn state_after_run_end(
        &self,
        end: &RunEnd,
        item: &Value,
        previous: &RunState,
    ) -> Result<Option<RunState>, String> {
        let Some(phase) = single_stage(item) else {
            return Ok(None);
        };
        let board_id = board_id_of(item);
        let Some(board) = self
            .boards
            .board(&end.org_id, &end.factory_project_id, board_id)?
        else {
            return Ok(None);
        };
        if board.phase_kind(phase) != Some(WorkKind::Working) {
            return Ok(None);
        }
        let pending = pending_phase_outcome(board.phases(), item).map(|pending| PhaseOutcome {
            outcome: pending.outcome.to_owned(),
        });
        let runs_again = match end.runs_again {
            None => RunAgain::Unknown,
            Some(true) => RunAgain::Yes,
            Some(false) => RunAgain::No,
        };
        Ok(after_run_end(
            previous,
            RunEndInput {
                phase,
                board: board.id(),
                kind: WorkKind::Working,
                role_matches: board.role_for_phase(phase) == Some(end.role.as_str()),
                run_end_id: end.run_end.as_deref().filter(|id| !id.is_empty()),
                runs_again,
                pending_outcome: pending,
                can_probe: board.can_probe(phase),
            },
        ))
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

/// The card's only stage, when it sits in exactly one.
fn single_stage(item: &Value) -> Option<&str> {
    match item.get("stages")?.as_array()?.as_slice() {
        [stage] => stage.as_str(),
        _ => None,
    }
}

fn board_id_of(item: &Value) -> &str {
    item.get("board").and_then(Value::as_str).unwrap_or("work")
}

fn to_payload(state: &RunState) -> Result<Value, String> {
    serde_json::to_value(state).map_err(|e| e.to_string())
}
