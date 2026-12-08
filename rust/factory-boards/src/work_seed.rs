//! Work as Factory stored it before new projects' Work dropped Triage: today's Work plus its
//! Triage phase and the moves into it. A project that existed before then, and so has no stored
//! Work row, is given this one, so an upgrade never changes the phases its cards can sit in.
//! Mirrors `workSeedWithTriage` in the installed `boards/work-seeds.js`; the replay test checks
//! the result against a capture of that function.

use crate::decl::{ExitToolDecl, Flag, GoalDecl, OutcomeDecl, RunnerDecl};
use crate::stored_board::{StoredBoard, StoredPhase};

/// The objective Building pursues, as `work.js` declares it.
const BUILD_OBJECTIVE: &str = "Build the plan approved in Planning for this work item. Done when every step of that plan is implemented on the work branch; the plan's verification gates (the tests, typecheck and lint it names, else the narrowest relevant ones) were run on the final head and passed; the branch is pushed; and the builder reported its outcome with factory_report_outcome (review after opening the change request, or replan if the plan proved wrong); the builder's latest message names the outcome and the pushed head. Factory moves the card once the run ends. Also done, with no outcome reported and the card left in Building, when the change request was opened but is tracked on its own card and the builder's latest message posts its link and says a person should confirm it is reviewed there. Continue while any of that is missing. Waiting only when the agent asked a person a question it cannot answer from the repository.";

pub(crate) fn names(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|key| (*key).to_owned()).collect()
}

pub(crate) fn phase(key: &str, name: &str, kind: &str, next: &[&str]) -> StoredPhase {
    StoredPhase {
        key: key.to_owned(),
        name: name.to_owned(),
        kind: kind.to_owned(),
        next_phases: Some(names(next)),
        ..StoredPhase::default()
    }
}

pub(crate) fn working(key: &str, name: &str, runner: RunnerDecl, next: &[&str]) -> StoredPhase {
    StoredPhase {
        runner: Some(runner),
        ..phase(key, name, "working", next)
    }
}

pub(crate) fn runner(skill: &str, context: &str) -> RunnerDecl {
    RunnerDecl {
        skill: Some(skill.to_owned()),
        context: Some(context.to_owned()),
        ..RunnerDecl::default()
    }
}

fn outcome(key: &str, label: &str, to: &str) -> OutcomeDecl {
    OutcomeDecl {
        key: key.to_owned(),
        label: Some(label.to_owned()),
        to: to.to_owned(),
    }
}

fn intake() -> StoredPhase {
    phase(
        "intake",
        "Intake",
        "resting",
        &["triage", "planning", "pr-review", "done", "canceled"],
    )
}

fn triage() -> StoredPhase {
    working(
        "triage",
        "Triage",
        runner("factory-triage", "triage"),
        &["intake", "planning", "done", "canceled"],
    )
}

fn planning() -> StoredPhase {
    StoredPhase {
        exit_tool: Some(ExitToolDecl {
            id: "submit_plan".to_owned(),
            auto_approve: Some(Flag::Bool(false)),
            ..crate::decl::ExitToolDecl::default()
        }),
        outcomes: vec![
            outcome("advance", "Plan approved", "execute"),
            outcome("rest", "Needs a person before planning can go on", "intake"),
            outcome("done", "Already done; nothing to build", "done"),
            outcome("cancel", "Not worth doing", "canceled"),
        ],
        ..working(
            "planning",
            "Planning",
            runner("factory-plan", "work"),
            &["execute", "triage", "intake", "done", "canceled"],
        )
    }
}

fn execute() -> StoredPhase {
    let goal = GoalDecl {
        objective: Some(BUILD_OBJECTIVE.to_owned()),
        max_runs: Some(20.0),
    };
    StoredPhase {
        outcomes: vec![
            outcome("review", "Change request opened for review", "pr-review"),
            outcome("replan", "The plan proved wrong", "planning"),
            outcome("done", "Nothing left to change", "done"),
            outcome("cancel", "Not worth doing", "canceled"),
        ],
        ..working(
            "execute",
            "Building",
            RunnerDecl {
                goal: Some(goal),
                ..runner("factory-build", "work")
            },
            &["pr-review", "planning", "done", "canceled"],
        )
    }
}

fn review() -> StoredPhase {
    StoredPhase {
        tools: names(&["factory_record_review_verdict", "factory_review_source"]),
        ..working(
            "pr-review",
            "Review",
            runner("factory-review", "review"),
            &["intake", "planning", "execute", "done", "canceled"],
        )
    }
}

/// Work with Triage: Triage follows Intake, and Planning may be reached from Triage.
pub fn work_seed_with_triage() -> StoredBoard {
    StoredBoard {
        key: "work".to_owned(),
        name: "Work".to_owned(),
        revision: 1,
        created_by: "factory".to_owned(),
        updated_by: "factory".to_owned(),
        description: None,
        phases: vec![
            intake(),
            triage(),
            planning(),
            execute(),
            review(),
            phase("done", "Done", "terminal", &["pr-review"]),
            phase("canceled", "Canceled", "terminal", &["intake", "pr-review"]),
        ],
    }
}
