use crate::contracts::factory_board_run::{
    CardRunState, InvokeSkill, PauseInput, PhaseOutcome, RunAgain, RunEndInput, RunState, WorkKind,
    after_run_end, after_run_pause, board_run_id, description,
};
use crate::contracts::factory_phase_outcomes::pending_phase_outcome;
use serde_json::{Map, Value};

use crate::board_workflow::ports::{
    AutoStart, Boards, MoveRequest, PhaseOutcomes, RunEnd, RunPause, RunStore, Transitions,
    WorkItems,
};
use crate::board_workflow::states::{MoveFacts, state_after_move};

pub struct Engine<'a> {
    pub work_items: &'a dyn WorkItems,
    pub boards: &'a dyn Boards,
    pub transitions: &'a dyn Transitions,
    pub store: &'a dyn RunStore,
    pub auto_start: &'a dyn AutoStart,
    pub outcomes: &'a dyn PhaseOutcomes,
}

impl Engine<'_> {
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
        // The board transition has already returned before workflow state is computed or saved.
        // Surface failures as partial success; durable reconciliation is still needed to recover
        // the workflow state if this post-transition path fails.
        let next = self
            .move_state(request, &run_id, &result)
            .map_err(|error| {
                format!(
                    "board transition response received, but workflow state update failed: {error}"
                )
            })?;
        if let Some(next) = next {
            let payload = to_payload(&next).map_err(|error| {
                format!(
                    "board transition response received, but workflow state update failed: {error}"
                )
            })?;
            self.store.put(&run_id, payload).map_err(|error| {
                format!(
                    "board transition response received, but workflow state update failed: {error}"
                )
            })?;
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use serde_json::{Value, json};

    use super::Engine;
    use crate::board_engine::phase_outcome_move::BoardEngine as OutcomeBoardEngine;
    use crate::board_workflow::board::Board;
    use crate::board_workflow::{
        AutoStart, Boards, MoveRequest, PhaseOutcomes, RunEnd, RunStore, Transitions, WorkItems,
    };
    use crate::contracts::factory_board_run::Actor;

    struct WorkItemsFailAfterTransition {
        calls: Cell<usize>,
    }

    impl WorkItems for WorkItemsFailAfterTransition {
        fn get(&self, _org_id: &str, _id: &str) -> Result<Option<Value>, String> {
            let call = self.calls.get() + 1;
            self.calls.set(call);
            match call {
                1 => Ok(Some(json!({"board": "work"}))),
                _ => Err("work item lookup unavailable".to_owned()),
            }
        }
    }

    struct SuccessfulTransition {
        calls: Cell<usize>,
    }

    impl Transitions for SuccessfulTransition {
        fn transition(&self, _request: &MoveRequest) -> Result<Value, String> {
            self.calls.set(self.calls.get() + 1);
            Ok(json!({"status": "accepted", "transitionId": "transition-1"}))
        }
    }

    struct EmptyRunStore;

    impl RunStore for EmptyRunStore {
        fn get(&self, _run_id: &str) -> Result<Option<Value>, String> {
            Ok(None)
        }

        fn put(&self, _run_id: &str, _payload: Value) -> Result<(), String> {
            Ok(())
        }

        fn delete(&self, _run_id: &str) -> Result<(), String> {
            Ok(())
        }
    }

    struct UnusedBoards;

    impl Boards for UnusedBoards {
        fn board(
            &self,
            _org_id: &str,
            _project_id: &str,
            _board_id: &str,
        ) -> Result<Option<Board>, String> {
            Ok(None)
        }
    }

    struct NoAutoStart;

    impl AutoStart for NoAutoStart {
        fn starts_in_auto_phase(
            &self,
            _board: &Board,
            _item: &Value,
            _run: &Value,
        ) -> Result<bool, String> {
            Ok(false)
        }
    }

    struct NoPhaseOutcomes;

    impl PhaseOutcomes for NoPhaseOutcomes {
        fn apply(
            &self,
            _run_end: &RunEnd,
            _board_engine: &dyn OutcomeBoardEngine,
        ) -> Result<bool, String> {
            Ok(false)
        }
    }

    #[test]
    fn request_move_reports_post_transition_work_item_lookup_failure_as_partial_success() {
        let work_items = WorkItemsFailAfterTransition {
            calls: Cell::new(0),
        };
        let transitions = SuccessfulTransition {
            calls: Cell::new(0),
        };
        let store = EmptyRunStore;
        let boards = UnusedBoards;
        let auto_start = NoAutoStart;
        let outcomes = NoPhaseOutcomes;
        let engine = Engine {
            work_items: &work_items,
            boards: &boards,
            transitions: &transitions,
            store: &store,
            auto_start: &auto_start,
            outcomes: &outcomes,
        };
        let request = MoveRequest {
            org_id: "org".to_owned(),
            factory_project_id: "project".to_owned(),
            work_item_id: "item".to_owned(),
            board: "work".to_owned(),
            stage: "build".to_owned(),
            expected_revision: 0,
            actor: Actor::Other,
            actor_id: None,
            actor_binding_id: None,
            actor_role: None,
            ingress: None,
            cause: None,
        };

        let error = engine
            .request_move(&request)
            .expect_err("state lookup failure after transition must not be reported as success");

        assert_eq!(transitions.calls.get(), 1, "transition already succeeded");
        assert!(error.contains("board transition response received"));
        assert!(error.contains("work item lookup unavailable"));
    }
}
