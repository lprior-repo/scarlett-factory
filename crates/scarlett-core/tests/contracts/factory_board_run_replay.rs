use scarlett_core::contracts::factory_board_run::{
    Actor, CardRunState, InvokeSkill, MoveInput, PauseInput, PhaseOutcome, RunAgain, RunEndInput,
    RunState, WorkKind, after_move, after_run_end, after_run_pause, board_run_id, description,
};
use serde_json::{Value, json};

fn move_input<'a>(transition_id: &'a str, phase: &'a str, board: &'a str) -> MoveInput<'a> {
    MoveInput {
        phase,
        board,
        kind: WorkKind::Working,
        actor: Actor::Human,
        transition_id,
        accepted: true,
        invoke_skill: InvokeSkill::Yes {
            untrusted_pull_request_event: false,
        },
        autonomy_armed: false,
        starts_in_auto_phase: false,
    }
}
fn end_input<'a>(phase: &'a str, board: &'a str, id: &'a str) -> RunEndInput<'a> {
    RunEndInput {
        phase,
        board,
        kind: WorkKind::Working,
        role_matches: true,
        run_end_id: Some(id),
        runs_again: RunAgain::Yes,
        pending_outcome: None,
        can_probe: true,
    }
}

#[test]
fn workflow_identity_and_state_schema_match_public_contract()
-> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(board_run_id("card/17"), "factory-board:card/17");
    let state = RunState {
        state: Some(CardRunState::AwaitingApproval),
        phase: Some("review".into()),
        ..RunState::default()
    };
    let encoded = serde_json::to_value(state)?;
    assert_eq!(
        encoded,
        json!({"state":"awaiting_approval", "phase":"review"})
    );
    let decoded: RunState = serde_json::from_value(encoded)?;
    assert_eq!(decoded.state, Some(CardRunState::AwaitingApproval));
    Ok(())
}

#[test]
fn accepted_move_is_replayed_and_windows_retain_latest_eight() {
    let initial = RunState::default();
    let first = after_move(&initial, move_input("transition-1", "build", "board-a"));
    assert_eq!(first.state, Some(CardRunState::Running));
    let duplicate = after_move(&first, move_input("transition-1", "other-phase", "board-b"));
    assert_eq!(duplicate, first);
    let moved = (2..=10).fold(first, |state, index| {
        after_move(
            &state,
            move_input(&format!("transition-{index}"), "build", "board-a"),
        )
    });
    assert_eq!(
        moved.applied_moves.as_deref(),
        Some(
            (3..=10)
                .map(|index| format!("transition-{index}"))
                .collect::<Vec<_>>()
                .as_slice()
        )
    );
}

#[test]
fn move_outcomes_keep_last_outcome_and_distinguish_blocked_starts() {
    let previous = RunState {
        last_outcome: Some("approved".into()),
        ..RunState::default()
    };
    let blocked = after_move(
        &previous,
        MoveInput {
            actor: Actor::Other,
            invoke_skill: InvokeSkill::Yes {
                untrusted_pull_request_event: false,
            },
            ..move_input("x", "build", "board-a")
        },
    );
    assert_eq!(blocked.state, Some(CardRunState::AwaitingStart));
    assert_eq!(blocked.last_outcome.as_deref(), Some("approved"));
    let untrusted = after_move(
        &previous,
        MoveInput {
            invoke_skill: InvokeSkill::Yes {
                untrusted_pull_request_event: true,
            },
            ..move_input("y", "review", "board-a")
        },
    );
    assert_eq!(untrusted.state, Some(CardRunState::AwaitingStart));
    let auto = after_move(
        &previous,
        MoveInput {
            actor: Actor::Other,
            starts_in_auto_phase: true,
            ..move_input("z", "auto", "board-a")
        },
    );
    assert_eq!(auto.state, Some(CardRunState::Running));
    let rejected = after_move(
        &auto,
        MoveInput {
            accepted: false,
            ..move_input("reject", "auto", "board-a")
        },
    );
    assert_eq!(rejected.applied_moves, auto.applied_moves);
}

#[test]
fn run_end_probes_once_and_needs_attention_on_second_end() -> Result<(), &'static str> {
    let prior = RunState {
        state: Some(CardRunState::Running),
        phase: Some("build".into()),
        board: Some("board-a".into()),
        ..RunState::default()
    };
    let probing = after_run_end(&prior, end_input("build", "board-a", "end-1"))
        .ok_or("first run end must transition")?;
    assert_eq!(probing.state, Some(CardRunState::Probing));
    assert_eq!(probing.probes, Some(1));
    assert_eq!(
        after_run_end(&probing, end_input("build", "board-a", "end-1")),
        None
    );
    let attention = after_run_end(&probing, end_input("build", "board-a", "end-2"))
        .ok_or("second run end must transition")?;
    assert_eq!(attention.state, Some(CardRunState::NeedsAttention));
    assert_eq!(
        attention.reason.as_deref(),
        Some("The agent's run ended twice without reporting how the phase ended.")
    );
    assert_eq!(
        attention.counted_run_ends.as_deref(),
        Some(["end-1", "end-2"].map(str::to_owned).as_slice())
    );
    Ok(())
}

#[test]
fn outcomes_are_distinct_and_reprobe_resets_on_board_or_phase_visit() -> Result<(), &'static str> {
    let prior = RunState {
        state: Some(CardRunState::NeedsAttention),
        phase: Some("build".into()),
        board: Some("board-a".into()),
        probes: Some(2),
        last_outcome: Some("old".into()),
        ..RunState::default()
    };
    let reprobe = after_run_end(&prior, end_input("build", "board-b", "end-3"))
        .ok_or("different board must start a fresh visit")?;
    assert_eq!(reprobe.state, Some(CardRunState::Probing));
    assert_eq!(reprobe.probes, Some(1));
    let phase_reprobe = after_run_end(&prior, end_input("review", "board-a", "end-4"))
        .ok_or("different phase must start a fresh visit")?;
    assert_eq!(phase_reprobe.probes, Some(1));
    let mut outcome_input = end_input("build", "board-a", "end-5");
    outcome_input.pending_outcome = Some(PhaseOutcome {
        outcome: "advance".into(),
    });
    outcome_input.role_matches = false;
    let outcome = after_run_end(&prior, outcome_input)
        .ok_or("pending outcome must be applied before role checks")?;
    assert_eq!(outcome.state, Some(CardRunState::Running));
    assert_eq!(outcome.last_outcome.as_deref(), Some("advance"));
    Ok(())
}

#[test]
fn role_phase_and_board_races_do_not_change_state() {
    let prior = RunState {
        state: Some(CardRunState::Running),
        phase: Some("build".into()),
        board: Some("board-a".into()),
        ..RunState::default()
    };
    let wrong_role = after_run_end(
        &prior,
        RunEndInput {
            role_matches: false,
            ..end_input("build", "board-a", "end-1")
        },
    );
    assert_eq!(wrong_role, None);
    let resting = after_run_end(
        &prior,
        RunEndInput {
            kind: WorkKind::Resting,
            ..end_input("build", "board-a", "end-2")
        },
    );
    assert_eq!(resting, None);
    let unknown = after_run_end(
        &prior,
        RunEndInput {
            runs_again: RunAgain::Unknown,
            ..end_input("build", "board-a", "end-3")
        },
    );
    assert_eq!(unknown, None);
    let pause = after_run_pause(
        &prior,
        PauseInput {
            phase: "build",
            board: "board-a",
            current_phase: "review",
            current_board: "board-a",
            kind: WorkKind::Working,
            role_matches: true,
        },
    );
    assert_eq!(pause, None);
}

#[test]
fn non_probe_end_and_pause_are_explicit_and_description_strips_internal_history()
-> Result<(), Box<dyn std::error::Error>> {
    let prior = RunState {
        state: Some(CardRunState::Running),
        phase: Some("build".into()),
        board: Some("board-a".into()),
        counted_run_ends: Some(vec!["old-end".into()]),
        applied_moves: Some(vec!["move-1".into()]),
        last_outcome: Some("keep".into()),
        ..RunState::default()
    };
    let no_goal = after_run_end(
        &prior,
        RunEndInput {
            can_probe: false,
            ..end_input("build", "board-a", "end-2")
        },
    )
    .ok_or("no-goal end must return awaiting start")?;
    assert_eq!(no_goal.state, Some(CardRunState::AwaitingStart));
    let paused = after_run_pause(
        &prior,
        PauseInput {
            phase: "build",
            board: "board-a",
            current_phase: "build",
            current_board: "board-a",
            kind: WorkKind::Working,
            role_matches: true,
        },
    )
    .ok_or("matching pause must await approval")?;
    assert_eq!(paused.state, Some(CardRunState::AwaitingApproval));
    assert_eq!(
        paused.applied_moves.as_deref(),
        Some(["move-1".to_owned()].as_slice())
    );
    let public = description(&prior).ok_or("persisted state must be describable")?;
    assert_eq!(public.board, None);
    assert_eq!(public.counted_run_ends, None);
    assert_eq!(public.applied_moves, None);
    assert_eq!(public.last_outcome.as_deref(), Some("keep"));
    assert_eq!(description(&RunState::default()), None);
    let value: Value = serde_json::to_value(public)?;
    assert!(value.get("board").is_none());
    assert!(value.get("appliedMoves").is_none());
    assert!(value.get("countedRunEnds").is_none());
    Ok(())
}

#[test]
fn carrying_omits_falsy_outcome_but_preserves_present_empty_histories() -> serde_json::Result<()> {
    let prior = RunState {
        state: Some(CardRunState::Running),
        last_outcome: Some(String::new()),
        counted_run_ends: Some(Vec::new()),
        applied_moves: Some(Vec::new()),
        ..RunState::default()
    };
    let carried = after_move(
        &prior,
        MoveInput {
            accepted: false,
            kind: WorkKind::Resting,
            ..move_input("unused", "rest", "board-b")
        },
    );
    assert_eq!(carried.last_outcome, None);
    assert_eq!(carried.counted_run_ends, Some(Vec::new()));
    assert_eq!(carried.applied_moves, Some(Vec::new()));
    let value = serde_json::to_value(carried)?;
    assert_eq!(value.get("countedRunEnds"), Some(&json!([])));
    assert_eq!(value.get("appliedMoves"), Some(&json!([])));
    assert!(value.get("lastOutcome").is_none());
    Ok(())
}
