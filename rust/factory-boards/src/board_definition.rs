//! `boardDefinitionOf` of `dist/boards/stored-board.js`: a board's storable definition, in the
//! shape the boards API reads and writes. The initial phase comes first and every phase's
//! resolved `nextPhases` is written out. Row metadata (`revision`, actors) is a seed's: revision
//! 1, created and updated by Factory; positions follow the phase order.

use crate::board::Board;
use crate::decl::{ExitToolDecl, Flag, GoalDecl, OutcomeDecl, RunnerDecl};
use crate::phase::{Phase, PhaseRunner};
use crate::stored_board::{StoredBoard, StoredPhase};

/// The actor Factory records on the rows it stores itself.
pub const FACTORY_ACTOR: &str = "factory";

/// A board's storable definition.
pub fn board_definition_of(board: &Board) -> StoredBoard {
    let initial = board
        .phases()
        .iter()
        .filter(|phase| phase.key == board.initial_phase());
    let rest = board
        .phases()
        .iter()
        .filter(|phase| phase.key != board.initial_phase());
    StoredBoard {
        key: board.id().to_owned(),
        name: board.name().to_owned(),
        revision: 1,
        created_by: FACTORY_ACTOR.to_owned(),
        updated_by: FACTORY_ACTOR.to_owned(),
        description: board.description().map(str::to_owned),
        phases: initial
            .chain(rest)
            .enumerate()
            .map(|(position, phase)| stored_phase(position, phase))
            .collect(),
    }
}

/// A phase as stored. A board's phases already carry only what their kind allows (a resting or
/// terminal phase has no runner, auto-start, exit tool, tools or outcomes), so nothing is dropped
/// here by kind.
fn stored_phase(position: usize, phase: &Phase) -> StoredPhase {
    StoredPhase {
        key: phase.key.clone(),
        position: i32::try_from(position).unwrap_or(i32::MAX),
        name: phase.name.clone(),
        description: phase.description.clone(),
        kind: phase.kind.as_str().to_owned(),
        next_phases: Some(phase.next_phases.clone()),
        runner: phase.runner.as_ref().map(runner_decl),
        auto_start: phase.auto_start,
        auto_start_when: phase.auto_start_when.clone(),
        exit_tool: phase.exit_tool.as_ref().map(|tool| ExitToolDecl {
            id: tool.id.clone(),
            auto_approve: Some(Flag::Bool(tool.auto_approve)),
            auto_approve_when: tool.auto_approve_when.clone(),
            ..ExitToolDecl::default()
        }),
        tools: phase.tools.clone(),
        outcomes: phase.outcomes.iter().map(outcome_decl).collect(),
    }
}

fn runner_decl(runner: &PhaseRunner) -> RunnerDecl {
    RunnerDecl {
        context: Some(runner.context.clone()),
        skill: runner.skill.clone(),
        instructions: runner.instructions.clone(),
        goal: runner.goal.as_ref().map(|goal| GoalDecl {
            objective: Some(goal.objective.clone()),
            max_runs: goal.max_runs.map(f64::from),
        }),
    }
}

fn outcome_decl(outcome: &crate::phase::Outcome) -> OutcomeDecl {
    OutcomeDecl {
        key: outcome.key.clone(),
        label: Some(outcome.label.clone()),
        to: outcome.to.clone(),
    }
}
