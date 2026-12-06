//! Pure state transitions for the durable per-card Factory board workflow.
use serde::{Deserialize, Serialize};

pub const FACTORY_BOARD_WORKFLOW_ID: &str = "factory-board";
pub const COUNTED_RUN_ENDS: usize = 8;
pub const APPLIED_MOVES: usize = 8;
const RUN_ID_PREFIX: &str = "factory-board:";
const NOT_RUN_AGAIN_REASON: &str =
    "The agent's run ended without reporting how the phase ended, and it will not be run again.";
const NO_OUTCOME_REASON: &str =
    "The agent's run ended twice without reporting how the phase ended.";

pub fn board_run_id(work_item_id: &str) -> String {
    format!("{RUN_ID_PREFIX}{work_item_id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardRunState {
    Resting,
    AwaitingStart,
    Running,
    Probing,
    AwaitingApproval,
    NeedsAttention,
    Terminal,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<CardRunState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counted_run_ends: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_moves: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    Working,
    Resting,
    Terminal,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    Human,
    Agent,
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvokeSkill {
    No,
    Yes { untrusted_pull_request_event: bool },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveInput<'a> {
    pub phase: &'a str,
    pub board: &'a str,
    pub kind: WorkKind,
    pub actor: Actor,
    pub transition_id: &'a str,
    pub accepted: bool,
    pub invoke_skill: InvokeSkill,
    pub autonomy_armed: bool,
    pub starts_in_auto_phase: bool,
}

pub fn after_move(previous: &RunState, input: MoveInput<'_>) -> RunState {
    let applied = previous
        .applied_moves
        .as_deref()
        .is_some_and(|moves| moves.iter().any(|id| id == input.transition_id));
    if input.accepted && applied && previous.state.is_some() {
        return previous.clone();
    }
    let invoke = if input.accepted {
        input.invoke_skill
    } else {
        InvokeSkill::No
    };
    if previous.phase.as_deref() == Some(input.phase)
        && previous.board.as_deref() == Some(input.board)
        && previous.state.is_some()
        && !matches!(invoke, InvokeSkill::Yes { .. })
    {
        return previous.clone();
    }
    let mut next = carried(previous);
    if input.accepted {
        push_window(&mut next.applied_moves, input.transition_id);
    }
    next.phase = Some(input.phase.to_owned());
    next.board = Some(input.board.to_owned());
    next.probes = Some(0);
    next.reason = None;
    next.state = Some(match input.kind {
        WorkKind::Resting => CardRunState::Resting,
        WorkKind::Terminal => CardRunState::Terminal,
        WorkKind::Working => match invoke {
            InvokeSkill::Yes {
                untrusted_pull_request_event: false,
            } if input.actor != Actor::Other
                || input.autonomy_armed
                || input.starts_in_auto_phase =>
            {
                CardRunState::Running
            }
            _ => CardRunState::AwaitingStart,
        },
    });
    next
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseOutcome {
    pub outcome: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunAgain {
    Unknown,
    Yes,
    No,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEndInput<'a> {
    pub phase: &'a str,
    pub board: &'a str,
    pub kind: WorkKind,
    pub role_matches: bool,
    pub run_end_id: Option<&'a str>,
    pub runs_again: RunAgain,
    /// A current phase outcome exists; applying it is outside this pure state transition.
    pub pending_outcome: Option<PhaseOutcome>,
    /// This working phase has a runner goal or exit tool.
    pub can_probe: bool,
}

pub fn after_run_end(previous: &RunState, input: RunEndInput<'_>) -> Option<RunState> {
    if input.kind != WorkKind::Working {
        return None;
    }
    let probes = if same_visit(previous, input.board, input.phase) {
        previous.probes.map_or(0, |count| count)
    } else {
        0
    };
    let mut next = carried(previous);
    next.phase = Some(input.phase.to_owned());
    next.board = Some(input.board.to_owned());
    next.probes = Some(probes);
    if let Some(outcome) = input.pending_outcome {
        next.state = Some(CardRunState::Running);
        next.last_outcome = Some(outcome.outcome);
        if let Some(id) = input.run_end_id {
            push_unique_window(&mut next.counted_run_ends, id);
        }
        return Some(next);
    }
    if input.run_end_id.is_some_and(|id| {
        previous
            .counted_run_ends
            .as_deref()
            .is_some_and(|ends| ends.iter().any(|seen| seen == id))
    }) {
        return None;
    }
    if !input.role_matches {
        return None;
    }
    if !input.can_probe {
        next.state = Some(CardRunState::AwaitingStart);
        if let Some(id) = input.run_end_id {
            push_window(&mut next.counted_run_ends, id);
        }
        return Some(next);
    }
    let runs_again = match input.runs_again {
        RunAgain::Unknown => return None,
        value => value,
    };
    let probing = runs_again == RunAgain::Yes && probes == 0;
    next.probes = Some(probes.saturating_add(1));
    next.state = Some(if probing {
        CardRunState::Probing
    } else {
        CardRunState::NeedsAttention
    });
    next.reason = (!probing).then(|| {
        if probes == 0 {
            NOT_RUN_AGAIN_REASON
        } else {
            NO_OUTCOME_REASON
        }
        .to_owned()
    });
    if let Some(id) = input.run_end_id {
        push_window(&mut next.counted_run_ends, id);
    }
    Some(next)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseInput<'a> {
    pub phase: &'a str,
    pub board: &'a str,
    pub current_phase: &'a str,
    pub current_board: &'a str,
    pub kind: WorkKind,
    pub role_matches: bool,
}
pub fn after_run_pause(previous: &RunState, input: PauseInput<'_>) -> Option<RunState> {
    if input.phase != input.current_phase
        || input.board != input.current_board
        || input.kind != WorkKind::Working
        || !input.role_matches
    {
        return None;
    }
    let mut next = carried(previous);
    next.state = Some(CardRunState::AwaitingApproval);
    next.phase = Some(input.current_phase.to_owned());
    next.board = Some(input.current_board.to_owned());
    next.probes = Some(
        if same_visit(previous, input.current_board, input.current_phase) {
            previous.probes.map_or(0, |count| count)
        } else {
            0
        },
    );
    Some(next)
}

pub fn description(state: &RunState) -> Option<RunState> {
    state.state.map(|_| RunState {
        counted_run_ends: None,
        applied_moves: None,
        board: None,
        ..state.clone()
    })
}

fn same_visit(previous: &RunState, board: &str, phase: &str) -> bool {
    previous.board.as_deref() == Some(board) && previous.phase.as_deref() == Some(phase)
}
fn carried(previous: &RunState) -> RunState {
    RunState {
        last_outcome: previous
            .last_outcome
            .as_ref()
            .filter(|value| !value.is_empty())
            .cloned(),
        counted_run_ends: previous.counted_run_ends.clone(),
        applied_moves: previous.applied_moves.clone(),
        ..RunState::default()
    }
}
fn push_window(window: &mut Option<Vec<String>>, value: &str) {
    let values = window.get_or_insert_with(Vec::new);
    if values.len() == 8 {
        values.remove(0);
    }
    values.push(value.to_owned());
}

fn push_unique_window(window: &mut Option<Vec<String>>, value: &str) {
    if !window
        .as_deref()
        .is_some_and(|values| values.iter().any(|existing| existing == value))
    {
        push_window(window, value);
    }
}
