//! Decision rules of the transition service (`rules/transition-service.js`): stale and
//! revision-conflict rejections, consent, acceptance of work, reached targets, and run
//! underway checks. Expectations follow the JS source's branches; the Work board is the
//! real compiled fixture.

use factory_board_workflow::transition::{
    Autonomy, CurrentPosition, DecisionKind, Ingress, RunDecision, TransitionActor,
    TransitionBoard, TransitionRequest, accepts_work, consent_effect, is_revision_conflict,
    reached_target, rejection, run_already_underway, stage_transition_message, stale_rejection,
    starts_run,
};
use serde_json::Value;

const BOARDS: &str = include_str!("fixtures/transition_boards.json");

type TestResult = Result<(), String>;

fn work_board() -> Result<TransitionBoard, String> {
    let boards: Value = serde_json::from_str(BOARDS).map_err(|e| e.to_string())?;
    let work = boards.get("work").ok_or("no work board")?;
    TransitionBoard::from_json(work)
}

fn agent(role: &str) -> TransitionActor {
    TransitionActor::Agent {
        binding_id: "b1".into(),
        role: role.into(),
    }
}

fn request(actor: TransitionActor, stage: &str) -> TransitionRequest {
    TransitionRequest {
        board: "work".into(),
        to_board: None,
        stage: stage.into(),
        actor,
        ingress: Ingress {
            identity: "i1".into(),
            transition_id: Some("t1".into()),
            kind: "agent".into(),
        },
        event_route: false,
        initial_entry: false,
        reenter: false,
        cause: None,
        expected_revision: 3,
    }
}

fn stages(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn stale_rejection_names_the_single_current_stage() -> TestResult {
    let now = stages(&["execute"]);
    let got = stale_rejection(
        "t1",
        "w1",
        &CurrentPosition {
            revision: 7,
            stages: &now,
        },
    );
    let want = "The card changed (now revision 7, in execute). Retry with expectedRevision 7 if the move still applies.";
    if got.reason != want || got.code != "stale" {
        return Err(format!("got {got:?}"));
    }
    Ok(())
}

#[test]
fn stale_rejection_lists_every_stage_when_not_single() -> TestResult {
    let now = stages(&["planning", "execute"]);
    let got = stale_rejection(
        "t1",
        "w1",
        &CurrentPosition {
            revision: 2,
            stages: &now,
        },
    );
    if !got.reason.contains("in planning, execute)") {
        return Err(format!("got {}", got.reason));
    }
    Ok(())
}

#[test]
fn rejection_reason_is_cut_to_512_utf16_units() -> TestResult {
    let long = format!("{}😀tail", "a".repeat(511));
    let got = rejection("t1", "w1", "policy", &long);
    let units: usize = got.reason.encode_utf16().count();
    if units > 512 || !got.reason.starts_with(&"a".repeat(511)) || got.reason.contains("tail") {
        return Err(format!("units {units}"));
    }
    Ok(())
}

#[test]
fn only_the_exact_commit_reason_is_a_revision_conflict() -> TestResult {
    let conflict = rejection(
        "t1",
        "w1",
        "stale",
        "The work item changed before this transition committed.",
    );
    let policy = rejection("t1", "w1", "stale", "The card changed elsewhere.");
    if !is_revision_conflict(&conflict) || is_revision_conflict(&policy) {
        return Err("classification wrong".into());
    }
    Ok(())
}

#[test]
fn event_route_disarms_without_recording_consent() -> TestResult {
    let mut req = request(TransitionActor::Human { id: "u1".into() }, "execute");
    req.event_route = true;
    let got = consent_effect(&req, true, true);
    if got.autonomy != Some(Autonomy::Disarm) || got.consented_by.is_some() {
        return Err(format!("{got:?}"));
    }
    Ok(())
}

#[test]
fn consent_follows_working_and_person_moves() -> TestResult {
    let human = TransitionActor::Human { id: "u1".into() };
    let person = consent_effect(&request(human.clone(), "execute"), true, true);
    let resting = consent_effect(&request(human, "intake"), false, true);
    let agent_move = consent_effect(&request(agent("work"), "execute"), true, false);
    let system = consent_effect(
        &request(TransitionActor::System { id: "s".into() }, "execute"),
        true,
        false,
    );
    if person.autonomy != Some(Autonomy::Arm) || person.consented_by.as_deref() != Some("u1") {
        return Err(format!("person {person:?}"));
    }
    if resting.autonomy != Some(Autonomy::Disarm) {
        return Err(format!("resting {resting:?}"));
    }
    if agent_move.autonomy.is_some() || agent_move.consented_by.as_deref() != Some("agent:b1") {
        return Err(format!("agent {agent_move:?}"));
    }
    if system.autonomy.is_some() || system.consented_by.is_some() {
        return Err(format!("system {system:?}"));
    }
    Ok(())
}

#[test]
fn work_is_accepted_only_into_the_build_phase_from_intake_or_a_non_build_seat() -> TestResult {
    let board = work_board()?;
    let accepted = accepts_work(&board, &board, "intake", "execute");
    let from_build = accepts_work(&board, &board, "execute", "execute");
    let from_review = accepts_work(&board, &board, "pr-review", "execute");
    let from_done = accepts_work(&board, &board, "done", "execute");
    let not_build = accepts_work(&board, &board, "intake", "pr-review");
    if !accepted || from_build || from_review || from_done || not_build {
        return Err(format!(
            "accepted={accepted} from_build={from_build} from_review={from_review} from_done={from_done} not_build={not_build}"
        ));
    }
    Ok(())
}

#[test]
fn agent_stale_move_to_current_position_reached_target() -> TestResult {
    let now = stages(&["execute"]);
    let got = reached_target(&request(agent("work"), "execute"), "work", &now);
    let person = reached_target(
        &request(TransitionActor::Human { id: "u1".into() }, "execute"),
        "work",
        &now,
    );
    let other_board = {
        let mut req = request(agent("work"), "execute");
        req.to_board = Some("review".into());
        reached_target(&req, "work", &now)
    };
    let multi = reached_target(
        &request(agent("work"), "execute"),
        "work",
        &stages(&["execute", "done"]),
    );
    if !got || person || other_board || multi {
        return Err(format!(
            "got={got} person={person} other={other_board} multi={multi}"
        ));
    }
    Ok(())
}

#[test]
fn run_start_on_the_same_board_is_already_underway() -> TestResult {
    let mut req = request(agent("work"), "execute");
    req.cause = Some("run_start".into());
    let decision = RunDecision {
        kind: DecisionKind::SendMessage {
            prepare_binding: true,
        },
        role: Some("work".into()),
    };
    if !run_already_underway(&req, &decision) {
        return Err("run_start same board should be underway".into());
    }
    req.to_board = Some("review".into());
    if !run_already_underway(&req, &decision) {
        return Err("cross-board run_start falls through to the seat check and matches".into());
    }
    let other_seat = RunDecision {
        kind: DecisionKind::Other,
        role: Some("review".into()),
    };
    if run_already_underway(&req, &other_seat) {
        return Err("cross-board run_start for another seat should not be underway".into());
    }
    Ok(())
}

#[test]
fn own_move_invoke_skill_that_starts_after_it_is_not_underway() -> TestResult {
    let req = request(agent("work"), "execute");
    let own = RunDecision {
        kind: DecisionKind::InvokeSkill {
            starts_after_own_move: true,
        },
        role: Some("work".into()),
    };
    let same_role = RunDecision {
        kind: DecisionKind::Other,
        role: Some("work".into()),
    };
    let other_role = RunDecision {
        kind: DecisionKind::Other,
        role: Some("review".into()),
    };
    if run_already_underway(&req, &own)
        || !run_already_underway(&req, &same_role)
        || run_already_underway(&req, &other_role)
    {
        return Err("underway classification wrong".into());
    }
    Ok(())
}

#[test]
fn only_skill_and_binding_message_decisions_start_a_run() -> TestResult {
    let skill = RunDecision {
        kind: DecisionKind::InvokeSkill {
            starts_after_own_move: false,
        },
        role: None,
    };
    let bound = RunDecision {
        kind: DecisionKind::SendMessage {
            prepare_binding: true,
        },
        role: None,
    };
    let plain = RunDecision {
        kind: DecisionKind::SendMessage {
            prepare_binding: false,
        },
        role: None,
    };
    if !starts_run(&skill) || !starts_run(&bound) || starts_run(&plain) {
        return Err("starts_run wrong".into());
    }
    Ok(())
}

#[test]
fn stage_message_names_boards_only_when_they_differ() -> TestResult {
    let same = stage_transition_message("intake", "planning", None);
    let cross = stage_transition_message("intake", "planning", Some(("work", "review")));
    if same != "This work was moved from the intake stage to the planning stage."
        || cross
            != "This work was moved from the intake stage on the work board to the planning stage on the review board."
    {
        return Err(format!("{same} | {cross}"));
    }
    Ok(())
}
