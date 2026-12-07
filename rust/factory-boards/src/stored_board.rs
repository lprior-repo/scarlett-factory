//! A stored board definition (`dist/boards/stored-board.js`): the row the boards API keeps, compiled
//! through the same validator as `defineBoard()`. Covers `storedBoardConfig` (phase defaults and the
//! duplicate-key check), `compileStoredBoard` without code behaviour, and `codeBehaviourConflicts`.
//! Not ported here: the code-behaviour attach (`compileStoredBoard(board, code)`, `mergeCodeBehaviour`),
//! `boardDefinitionOf` and `sameBoardDefinition`, the zod input schemas, and the fields the declaration
//! does not model. See `rust/MAP.md` § factory-boards.

use std::collections::HashMap;

use crate::board::{Board, BoardResult, refuse};
use crate::decl::{BoardDecl, ExitToolDecl, Flag, OutcomeDecl, PhaseDecl, RunnerDecl};

/// A stored phase as the row holds it. `next_phases` is `None` when unset (resting and working
/// phases then move to every other phase, terminal ones to none).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredPhase {
    pub key: String,
    pub position: i32,
    pub name: String,
    pub kind: String,
    pub next_phases: Option<Vec<String>>,
    pub runner_context: Option<String>,
    pub auto_start: bool,
    pub auto_start_when: bool,
    pub exit_tool: Option<ExitToolDecl>,
    pub tools: Vec<String>,
    pub outcomes: Vec<OutcomeDecl>,
}

/// A stored board: its key, name and phases in order. The first phase is where cards start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredBoard {
    pub key: String,
    pub name: String,
    pub revision: i32,
    pub created_by: String,
    pub updated_by: String,
    pub phases: Vec<StoredPhase>,
}

/// `storedNextPhases`: the explicit list if set, else nothing for terminal phases and every other phase otherwise.
fn stored_next_phases(phase: &StoredPhase, phases: &[StoredPhase]) -> Vec<String> {
    if let Some(next) = &phase.next_phases {
        return next.clone();
    }
    if phase.kind == "terminal" {
        return Vec::new();
    }
    phases
        .iter()
        .filter(|other| other.key != phase.key)
        .map(|other| other.key.clone())
        .collect()
}

/// `storedBoardConfig` without code behaviour: the declaration `Board::define` validates.
pub fn stored_board_config(board: &StoredBoard) -> BoardResult<BoardDecl> {
    let Some(initial) = board.phases.first() else {
        return refuse("A board must define at least one phase.");
    };
    let mut seen: Vec<&str> = Vec::with_capacity(board.phases.len());
    let mut phases = Vec::with_capacity(board.phases.len());
    for phase in &board.phases {
        if seen.contains(&phase.key.as_str()) {
            return refuse(format!(
                "Board \"{}\" declares phase \"{}\" more than once.",
                board.key, phase.key
            ));
        }
        seen.push(&phase.key);
        let decl = PhaseDecl {
            name: Some(phase.name.clone()),
            kind: phase.kind.clone(),
            next_phases: stored_next_phases(phase, &board.phases),
            runner: phase.runner_context.as_ref().map(|context| RunnerDecl {
                context: Some(context.clone()),
            }),
            auto_start: phase.auto_start.then_some(Flag::Bool(true)),
            auto_start_when: phase.auto_start_when,
            exit_tool: phase.exit_tool.clone(),
            tools: (!phase.tools.is_empty()).then(|| phase.tools.clone()),
            outcomes: (!phase.outcomes.is_empty()).then(|| phase.outcomes.clone()),
            ..PhaseDecl::default()
        };
        phases.push((phase.key.clone(), decl));
    }
    Ok(BoardDecl {
        id: board.key.clone(),
        name: Some(board.name.clone()),
        initial_phase: initial.key.clone(),
        phases,
        ..BoardDecl::default()
    })
}

/// `compileStoredBoard(board)` without code: validates through `Board::define`.
pub fn compile_stored_board(board: &StoredBoard) -> BoardResult<Board> {
    Board::define(&stored_board_config(board)?)
}

/// `codeBehaviourConflicts`: why a stored edit of a code board can't run with that board's code
/// behaviour, one reason per locked change. Empty when it can.
pub fn code_behaviour_conflicts(board: &StoredBoard, code: &Board) -> Vec<String> {
    // A JS `Map` keeps the last entry for a repeated key.
    let stored: HashMap<&str, &StoredPhase> = board
        .phases
        .iter()
        .map(|phase| (phase.key.as_str(), phase))
        .collect();
    let mut conflicts = Vec::new();
    let first_key = board.phases.first().map(|phase| phase.key.as_str());
    if first_key != Some(code.initial_phase()) {
        conflicts.push(format!(
            "Cards on board \"{}\" start in \"{}\"; keep it the first phase.",
            code.id(),
            code.initial_phase()
        ));
    }
    for phase in code.phases() {
        let label = format!("Phase \"{}\"", phase.key);
        let Some(edited) = stored.get(phase.key.as_str()) else {
            conflicts.push(format!(
                "{label} has code behaviour on board \"{}\"; it can't be removed.",
                code.id()
            ));
            continue;
        };
        let code_kind = phase.kind.as_str();
        if edited.kind != code_kind {
            conflicts.push(format!(
                "{label} must stay {code_kind}; its code behaviour depends on it."
            ));
            continue;
        }
        let next = stored_next_phases(edited, &board.phases);
        for target in &phase.next_phases {
            if next.contains(target) {
                continue;
            }
            conflicts.push(format!(
                "{label}: Factory's code moves cards from it to \"{target}\"; keep it in nextPhases."
            ));
        }
    }
    conflicts
}
