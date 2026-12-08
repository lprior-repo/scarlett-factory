//! A stored board definition (`dist/boards/stored-board.js`): the row the boards API keeps, compiled
//! through the same validator as `defineBoard()`. Covers `storedBoardConfig` (phase defaults, the
//! duplicate-key check and the code behaviour attached to it), `compileStoredBoard` with and without
//! code, `mergeCodeBehaviour` and `codeBehaviourConflicts`.
//! Not ported here: `boardDefinitionOf` and `sameBoardDefinition`, the zod input schemas, and the
//! hidden code-board link `compileBoardDefinition` sets (`codeBoardOf`, not part of a definition).
//! See `rust/MAP.md` § factory-boards.

use std::collections::HashMap;

use serde_json::Value;

use crate::board::{Board, BoardResult, refuse};
use crate::decl::{
    BoardDecl, Callable, EventRulesDecl, ExitToolDecl, Flag, OutcomeDecl, PhaseDecl, RunnerDecl,
    SourceClosedDecl, ToolRuleDecl,
};

/// A stored phase as the row holds it. `next_phases` is `None` when unset (resting and working
/// phases then move to every other phase, terminal ones to none).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredPhase {
    pub key: String,
    pub position: i32,
    pub name: String,
    pub description: Option<String>,
    pub kind: String,
    pub next_phases: Option<Vec<String>>,
    pub runner: Option<RunnerDecl>,
    pub auto_start: bool,
    pub auto_start_when: Option<Value>,
    pub exit_tool: Option<ExitToolDecl>,
    pub tools: Vec<String>,
    pub outcomes: Vec<OutcomeDecl>,
}

/// A stored board: its key, name, description and phases in order. The first phase is where cards
/// start.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredBoard {
    pub key: String,
    pub name: String,
    pub revision: i32,
    pub created_by: String,
    pub updated_by: String,
    pub description: Option<String>,
    pub phases: Vec<StoredPhase>,
}

/// The board-level code behaviour a code board carries onto its project edits.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Behaviour {
    pub tools: Option<Vec<ToolRuleDecl>>,
    pub events: Option<Vec<EventRulesDecl>>,
    pub transition_policy: Option<Callable>,
    pub source_closed: Option<SourceClosedDecl>,
}

impl Behaviour {
    /// The behaviour a code board declares: its tool rules, event rules, transition policy and
    /// `sourceClosed`, each only when present.
    pub fn of(code: &Board) -> Self {
        Self {
            tools: non_empty(code.tools()),
            events: non_empty(code.events()),
            transition_policy: code.has_transition_policy().then_some(Callable::Function),
            source_closed: code.source_closed().map(|closed| SourceClosedDecl {
                completed: closed.completed.clone(),
                canceled: closed.canceled.clone(),
            }),
        }
    }
}

fn non_empty<T: Clone>(items: &[T]) -> Option<Vec<T>> {
    (!items.is_empty()).then(|| items.to_vec())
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
    stored_board_config_with(board, Behaviour::default())
}

/// `storedBoardConfig(board, behaviour)`: the stored declaration with the given code behaviour.
pub fn stored_board_config_with(
    board: &StoredBoard,
    behaviour: Behaviour,
) -> BoardResult<BoardDecl> {
    let Some(initial) = board.phases.first() else {
        return refuse("A board must define at least one phase.");
    };
    let mut phases: Vec<(String, PhaseDecl)> = Vec::with_capacity(board.phases.len());
    for phase in &board.phases {
        if phases.iter().any(|(key, _)| *key == phase.key) {
            return refuse(format!(
                "Board \"{}\" declares phase \"{}\" more than once.",
                board.key, phase.key
            ));
        }
        let decl = PhaseDecl {
            name: Some(phase.name.clone()),
            description: phase.description.clone(),
            kind: phase.kind.clone(),
            next_phases: stored_next_phases(phase, &board.phases),
            runner: phase.runner.clone(),
            auto_start: phase.auto_start.then_some(Flag::Bool(true)),
            auto_start_when: phase
                .auto_start_when
                .clone()
                .filter(|condition| !condition.is_null()),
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
        description: board.description.clone(),
        initial_phase: initial.key.clone(),
        phases,
        tools: behaviour.tools,
        events: behaviour.events,
        transition_policy: behaviour.transition_policy,
        source_closed: behaviour.source_closed,
        ..BoardDecl::default()
    })
}

/// `compileStoredBoard(board, code)`: without code, the stored definition alone; with code, the
/// stored phases under the code's behaviour, refused when an edit can't honour that behaviour.
pub fn compile_stored_board(board: &StoredBoard, code: Option<&Board>) -> BoardResult<Board> {
    let Some(code) = code else {
        return Board::define(&stored_board_config(board)?);
    };
    let conflicts = code_behaviour_conflicts(board, code);
    if !conflicts.is_empty() {
        return refuse(conflicts.join(" "));
    }
    Board::define(&stored_board_config_with(board, Behaviour::of(code))?)
}

/// `codeBehaviourConflicts`: why a stored edit of a code board can't run with that board's code
/// behaviour, one reason per locked change. Empty when it can.
pub fn code_behaviour_conflicts(board: &StoredBoard, code: &Board) -> Vec<String> {
    // A JS `Map` keeps the last entry for a repeated key.
    let stored = stored_map(board);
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

/// The board a stored row runs as after `mergeCodeBehaviour`, and the problems that kept some of
/// the code behaviour out.
#[derive(Debug)]
pub struct MergedBoard {
    pub board: Board,
    pub problems: Vec<String>,
}

/// `mergeCodeBehaviour(row, code)`: serves a stored row of a code board's key with the code
/// behaviour that still fits it. Nothing is refused: a row that falls out of step with its code
/// still runs, and each piece that doesn't fit is reported in `problems`. Errors only when the
/// row itself is invalid.
pub fn merge_code_behaviour(row: &StoredBoard, code: &Board) -> BoardResult<MergedBoard> {
    let stored = stored_map(row);
    let mut problems = move_problems(row, code, &stored);
    let missing: Vec<String> = code
        .phases()
        .iter()
        .filter(|phase| !stored.contains_key(phase.key.as_str()))
        .map(|phase| phase.key.clone())
        .collect();
    let unfit = (!missing.is_empty()).then(|| missing_phases(&missing, "stored"));
    let mut behaviour = fitting_code_behaviour(row, code, unfit.as_deref(), &mut problems);
    if let Some(closed) = code.source_closed() {
        let (declared, problem) = source_closed_behaviour(row, &stored, closed);
        problems.extend(problem);
        behaviour.source_closed = declared;
    }
    match stored_board_config_with(row, behaviour).and_then(|config| Board::define(&config)) {
        Ok(board) => Ok(MergedBoard { board, problems }),
        Err(error) => {
            let board = Board::define(&stored_board_config(row)?)?;
            problems.push(format!(
                "Board \"{}\" runs without its code behaviour: {}",
                row.key,
                error.message()
            ));
            Ok(MergedBoard { board, problems })
        }
    }
}

/// The code behaviour that still fits a row: tool rules, event rules and transition policy. Each
/// one that a missing phase keeps out is reported in `problems` instead.
fn fitting_code_behaviour(
    row: &StoredBoard,
    code: &Board,
    unfit: Option<&str>,
    problems: &mut Vec<String>,
) -> Behaviour {
    let mut behaviour = Behaviour::default();
    if !code.tools().is_empty() {
        behaviour.tools = non_empty(code.tools());
        if let Some(unfit) = unfit {
            problems.push(format!(
                "Board \"{}\" keeps its code tool rules ({}), but can't move cards where they lead: {unfit}",
                row.key,
                code.tools().iter().map(|rule| rule.name.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
    }
    if !code.events().is_empty() {
        match unfit {
            Some(unfit) => problems.push(format!(
                "Board \"{}\" runs without its code event rules ({}): {unfit}",
                row.key,
                code.events()
                    .iter()
                    .map(|rules| rules.integration.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            None => behaviour.events = non_empty(code.events()),
        }
    }
    if code.has_transition_policy() {
        match unfit {
            Some(unfit) => problems.push(format!(
                "Board \"{}\" runs without its code transition policy: {unfit}",
                row.key
            )),
            None => behaviour.transition_policy = Some(Callable::Function),
        }
    }
    behaviour
}

/// The `sourceClosed` behaviour a row can carry, or the problem that keeps it out.
fn source_closed_behaviour(
    row: &StoredBoard,
    stored: &HashMap<&str, &StoredPhase>,
    closed: &crate::board::SourceClosed,
) -> (Option<SourceClosedDecl>, Option<String>) {
    let keys = [closed.completed.as_str(), closed.canceled.as_str()];
    let missing: Vec<String> = keys
        .iter()
        .filter(|key| !stored.contains_key(**key))
        .map(|key| (*key).to_owned())
        .collect();
    let open: Vec<&str> = keys
        .iter()
        .copied()
        .filter(|key| {
            stored
                .get(key)
                .is_some_and(|phase| phase.kind != "terminal")
        })
        .collect();
    let problem = if !missing.is_empty() {
        Some(format!(
            "Board \"{}\" doesn't move cards when their source closes: {}",
            row.key,
            missing_phases(&missing, "stored")
        ))
    } else if !open.is_empty() {
        let detail = match open.as_slice() {
            [only] => format!("phase \"{only}\" isn't terminal."),
            many => format!("phases {} aren't terminal.", quoted(many)),
        };
        Some(format!(
            "Board \"{}\" doesn't move cards when their source closes: {detail}",
            row.key
        ))
    } else {
        None
    };
    let declared = problem.is_none().then(|| SourceClosedDecl {
        completed: closed.completed.clone(),
        canceled: closed.canceled.clone(),
    });
    (declared, problem)
}

/// The `nextPhases` problems of `mergeCodeBehaviour`: code moves a stored row doesn't allow.
fn move_problems(
    row: &StoredBoard,
    code: &Board,
    stored: &HashMap<&str, &StoredPhase>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for phase in code.phases() {
        let Some(edited) = stored.get(phase.key.as_str()) else {
            continue;
        };
        if edited.kind != phase.kind.as_str() {
            continue;
        }
        let allowed = stored_next_phases(edited, &row.phases);
        for target in &phase.next_phases {
            if stored.contains_key(target.as_str()) && !allowed.contains(target) {
                problems.push(format!(
                    "Board \"{}\" doesn't let phase \"{}\" move cards to \"{target}\", so Factory's code can't make that move.",
                    row.key, phase.key
                ));
            }
        }
    }
    problems
}

/// A JS `Map` of a board's phases by key: the last entry for a repeated key wins.
fn stored_map(board: &StoredBoard) -> HashMap<&str, &StoredPhase> {
    board
        .phases
        .iter()
        .map(|phase| (phase.key.as_str(), phase))
        .collect()
}

/// `missingPhases`: the phases named as absent from the stored row.
fn missing_phases(keys: &[String], state: &str) -> String {
    match keys {
        [only] => format!("phase \"{only}\" isn't {state}."),
        many => format!("phases {} aren't {state}.", quoted(many)),
    }
}

/// Keys as `"a", "b"`.
fn quoted<S: AsRef<str>>(keys: &[S]) -> String {
    keys.iter()
        .map(|key| format!("\"{}\"", key.as_ref()))
        .collect::<Vec<_>>()
        .join(", ")
}
