use serde_json::{Map, Value, json};
use std::collections::HashSet;

const RUNNERS: &str = "work-phase-runners-v1";
const SELF_REVIEW: &str = "self-review-switch-v1";
const AUTO_RUN: &str = "auto-run-switch-v1";
const OUTCOMES: &str = "work-phase-outcomes-v1";
pub(super) const NEW_PROJECT_SEED_ACTOR: &str = "factory:new-project";
const CODE_WORK_PHASES: [&str; 6] = [
    "intake",
    "planning",
    "execute",
    "pr-review",
    "done",
    "canceled",
];

pub(super) struct RetiredSettings<'a> {
    pub self_review_enabled: bool,
    pub auto_run_enabled: bool,
    pub occupied_phases: Option<&'a HashSet<String>>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum MigrationError {
    #[error("the project's cards can't be read yet")]
    OccupiedPhasesUnavailable,
}

const BUILD_OBJECTIVE: &str = "Build the plan approved in Planning for this work item. Done when every step of that plan is implemented on the work branch; the plan's verification gates (the tests, typecheck and lint it names, else the narrowest relevant ones) were run on the final head and passed; the branch is pushed; and the builder reported its outcome with factory_report_outcome (review after opening the change request, or replan if the plan proved wrong); the builder's latest message names the outcome and the pushed head. Factory moves the card once the run ends. Also done, with no outcome reported and the card left in Building, when the change request was opened but is tracked on its own card and the builder's latest message posts its link and says a person should confirm it is reviewed there. Continue while any of that is missing. Waiting only when the agent asked a person a question it cannot answer from the repository.";
const SELF_REVIEW_BUILD_OBJECTIVE: &str = "Build the plan approved in Planning for this work item. Done when every step of that plan is implemented on the work branch; the plan's verification gates (the tests, typecheck and lint it names, else the narrowest relevant ones) were run on the final head and passed; the branch is pushed; and the builder reported its outcome with factory_report_outcome (review or pr-review as the builder's hand-off says, or planning if the plan proved wrong); the builder's latest message names the outcome and the pushed head. Factory moves the card once the run ends. Also done, with no outcome reported and the card left in Building, when the change request was opened but is tracked on its own card and the builder's latest message posts its link and says a person should confirm it is reviewed there. Continue while any of that is missing. Waiting only when the agent asked a person a question it cannot answer from the repository.";
const MOVE_OBJECTIVE_ONE: &str = "Build the plan approved in Planning for this work item. Done when every step of that plan is implemented on the work branch; the plan's verification gates (the tests, typecheck and lint it names, else the narrowest relevant ones) were run on the final head and passed; the branch is pushed; and the card was moved on with factory_transition_work_item out of Building (to Review after opening the change request, or back to Planning if the plan proved wrong); the builder's latest message names the move and the pushed head. Also done, with the card left in Building, when the change request was opened but is tracked on its own card and the builder's latest message posts its link and says a person should confirm it is reviewed there. Continue while any of that is missing. Waiting only when the agent asked a person a question it cannot answer from the repository.";
const MOVE_OBJECTIVE_TWO: &str = "Build the plan approved in Planning for this work item. Done when every step of that plan is implemented on the work branch; the plan's verification gates (the tests, typecheck and lint it names, else the narrowest relevant ones) were run on the final head and passed; the branch is pushed; and the card was moved on with factory_transition_work_item out of Building (to Review or PR review as the builder's hand-off says, or back to Planning if the plan proved wrong); the builder's latest message names the move and the pushed head. Also done, with the card left in Building, when the change request was opened but is tracked on its own card and the builder's latest message posts its link and says a person should confirm it is reviewed there. Continue while any of that is missing. Waiting only when the agent asked a person a question it cannot answer from the repository.";

pub(super) fn work_seed() -> Value {
    json!({
        "key": "work", "name": "Work",
        "phases": [
            {"key":"intake","name":"Intake","kind":"resting","nextPhases":["triage","planning","pr-review","done","canceled"]},
            {"key":"triage","name":"Triage","kind":"working","runner":{"skill":"factory-triage","context":"triage"},"nextPhases":["intake","planning","done","canceled"]},
            {"key":"planning","name":"Planning","kind":"working","nextPhases":["execute","triage","intake","done","canceled"],"runner":{"skill":"factory-plan","context":"work"},"exitTool":{"id":"submit_plan","autoApprove":false},"outcomes":planning_outcomes()},
            {"key":"execute","name":"Building","kind":"working","nextPhases":["pr-review","planning","done","canceled"],"runner":{"skill":"factory-build","context":"work","goal":{"objective":BUILD_OBJECTIVE,"maxRuns":20}},"outcomes":execute_outcomes()},
            {"key":"pr-review","name":"Review","kind":"working","nextPhases":["intake","planning","execute","done","canceled"],"runner":{"skill":"factory-review","context":"review"},"tools":["factory_record_review_verdict","factory_review_source"]},
            {"key":"done","name":"Done","kind":"terminal","nextPhases":["pr-review"]},
            {"key":"canceled","name":"Canceled","kind":"terminal","nextPhases":["intake","pr-review"]}
        ]
    })
}

pub(super) fn new_project_work_seed() -> Value {
    let mut seed = work_seed();
    if let Some(phases) = seed["phases"].as_array_mut() {
        phases.retain_mut(|phase| {
            if let Some(next) = phase["nextPhases"].as_array_mut() {
                next.retain(|key| key != "triage");
            }
            phase["key"] != "triage"
        });
    }
    seed
}

fn planning_outcomes() -> Value {
    json!([
        {"key":"advance","label":"Plan approved","to":"execute"},
        {"key":"rest","label":"Needs a person before planning can go on","to":"intake"},
        {"key":"done","label":"Already done; nothing to build","to":"done"},
        {"key":"cancel","label":"Not worth doing","to":"canceled"}
    ])
}
fn execute_outcomes() -> Value {
    json!([
        {"key":"review","label":"Change request opened for review","to":"pr-review"},
        {"key":"replan","label":"The plan proved wrong","to":"planning"},
        {"key":"done","label":"Nothing left to change","to":"done"},
        {"key":"cancel","label":"Not worth doing","to":"canceled"}
    ])
}

fn phases(board: &Value) -> &[Value] {
    board
        .get("phases")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}
fn key(phase: &Value) -> &str {
    phase.get("key").and_then(Value::as_str).unwrap_or("")
}
fn kind(phase: &Value) -> &str {
    phase.get("kind").and_then(Value::as_str).unwrap_or("")
}
fn object(value: &mut Value) -> Option<&mut Map<String, Value>> {
    if !value.is_object() {
        *value = Value::Object(Map::new());
    }
    value.as_object_mut()
}
fn set_phase_field(phase: &mut Value, field: &str, value: Value) {
    if let Some(object) = object(phase) {
        object.insert(field.to_owned(), value);
    }
}
fn array_contains(values: Option<&Value>, needle: &str) -> bool {
    values
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(needle)))
}
fn normalized(field: &str, value: Option<&Value>) -> Value {
    let Some(value) = value else {
        return Value::Null;
    };
    if value.is_null()
        || value == &Value::Bool(false)
        || (field == "tools" && value.as_array().is_some_and(Vec::is_empty))
    {
        Value::Null
    } else {
        value.clone()
    }
}
fn same_field(field: &str, a: Option<&Value>, b: Option<&Value>) -> bool {
    normalized(field, a) == normalized(field, b)
}
fn old_default(phase_key: &str, field: &str, stored: Option<&Value>) -> bool {
    let empty: Value = Value::Null;
    let old = match (phase_key, field) {
        ("triage", "runner") => json!([{"context":"triage"}]),
        ("triage", "nextPhases") => json!([["intake", "planning", "done", "canceled"]]),
        ("planning", "runner")
        | ("execute", "runner")
        | ("review", "runner")
        | ("pr-review", "runner") => json!([{"context":"work"}]),
        ("planning", "exitTool") => json!([{"id":"submit_plan","autoApprove":false}]),
        ("planning", "nextPhases") => json!([["execute", "triage", "intake", "done", "canceled"]]),
        ("execute", "nextPhases") => json!([["review", "planning", "done", "canceled"]]),
        ("review", "nextPhases") => json!([
            ["execute", "intake", "done", "canceled"],
            ["execute", "intake", "pr-review", "done", "canceled"]
        ]),
        ("pr-review", "nextPhases") => json!([
            ["intake", "done", "canceled"],
            ["intake", "planning", "execute", "done", "canceled"]
        ]),
        (_, "exitTool" | "tools" | "autoStart" | "autoStartWhen") => json!([null]),
        _ => json!([]),
    };
    old.as_array().is_some_and(|values| {
        values
            .iter()
            .any(|candidate| same_field(field, Some(candidate), stored))
    }) || (old.is_null() && same_field(field, stored, Some(&empty)))
}

fn self_review_seed() -> Value {
    let mut seed = work_seed();
    let mut list = seed["phases"].as_array().cloned().unwrap_or_default();
    for phase in &mut list {
        if key(phase) == "execute" {
            set_phase_field(
                phase,
                "nextPhases",
                json!(["review", "pr-review", "planning", "done", "canceled"]),
            );
            phase["runner"]["goal"]["objective"] = SELF_REVIEW_BUILD_OBJECTIVE.into();
            if let Some(fields) = phase.as_object_mut() {
                fields.remove("outcomes");
            }
        }
    }
    let review = json!({
        "key":"review","name":"Review","kind":"working",
        "runner":{"skill":"factory-self-review","context":"review"},
        "autoStart":true,
        "autoStartWhen":{"operator":"AND","conditions":[{"field":"item.pullRequest","operator":"not_exists"}]},
        "tools":["factory_record_review_verdict"],
        "nextPhases":["execute","intake","pr-review","done","canceled"]
    });
    if let Some(index) = list.iter().position(|phase| key(phase) == "execute") {
        list.insert(index + 1, review);
    }
    seed["phases"] = Value::Array(list);
    seed
}

fn migrate_runners(board: &mut Value) -> bool {
    let seed = self_review_seed();
    let mut current = phases(board).to_vec();
    let phase_keys: HashSet<String> = current.iter().map(|phase| key(phase).to_owned()).collect();
    for phase in &mut current {
        let original = phase.clone();
        let phase_key = key(phase).to_owned();
        let Some(target) = phases(&seed)
            .iter()
            .find(|candidate| key(candidate) == phase_key)
        else {
            continue;
        };
        if kind(target) != kind(phase)
            || !matches!(
                phase_key.as_str(),
                "triage" | "planning" | "execute" | "review" | "pr-review"
            )
        {
            continue;
        }
        let target_runner = target.get("runner");
        let mut next = phase.clone();
        if let Some(target_runner) = target_runner {
            let old_runner = phase
                .get("runner")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut runner = Value::Object(old_runner);
            let old_context = phase
                .get("runner")
                .and_then(|r| r.get("context"))
                .and_then(Value::as_str);
            let old_context_default = match phase_key.as_str() {
                "triage" => Some("triage"),
                "planning" | "execute" | "review" | "pr-review" => Some("work"),
                _ => None,
            };
            if let Some(target_context) = target_runner.get("context")
                && old_context != target_context.as_str()
                && (old_context.is_none() || old_context == old_context_default)
            {
                runner["context"] = target_context.clone();
            }
            for part in ["skill", "goal"] {
                if let Some(value) = target_runner.get(part)
                    && phase.get("runner").and_then(|r| r.get(part)).is_none()
                {
                    runner[part] = value.clone();
                }
            }
            if runner != phase.get("runner").cloned().unwrap_or(Value::Null) {
                next["runner"] = runner;
            }
        }
        let Some(target_map) = target.as_object() else {
            continue;
        };
        for field in [
            "runner",
            "exitTool",
            "tools",
            "autoStart",
            "autoStartWhen",
            "nextPhases",
        ] {
            if field == "runner" {
                continue;
            }
            let target_value = target_map.get(field).cloned().unwrap_or(Value::Null);
            if same_field(field, Some(&target_value), phase.get(field))
                || !old_default(&phase_key, field, phase.get(field))
            {
                continue;
            }
            if field == "nextPhases"
                && target_value.as_array().is_some_and(|moves| {
                    moves
                        .iter()
                        .any(|v| !phase_keys.contains(v.as_str().unwrap_or("")))
                })
            {
                continue;
            }
            next[field] = target_value;
        }
        let moves: Vec<String> = next
            .get("nextPhases")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_else(|| {
                phase_keys
                    .iter()
                    .filter(|k| **k != phase_key)
                    .cloned()
                    .collect()
            });
        let seed_moves: Vec<String> = target
            .get("nextPhases")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .filter(|k| phase_keys.contains(k))
                    .collect()
            })
            .unwrap_or_default();
        let goal_filled = target_runner.and_then(|r| r.get("goal")).is_some()
            && phase.get("runner").and_then(|r| r.get("goal")).is_none();
        let goal_ok = !goal_filled || seed_moves.iter().all(|m| moves.contains(m));
        if !goal_ok && let Some(runner) = next.get_mut("runner").and_then(Value::as_object_mut) {
            runner.remove("goal");
        }
        let runner_matches_target = ["skill", "context"].iter().all(|part| {
            next.get("runner").and_then(|r| r.get(*part))
                == target_runner.and_then(|r| r.get(*part))
        });
        if !runner_matches_target {
            for field in ["tools", "autoStart", "autoStartWhen"] {
                if next.get(field) != original.get(field) {
                    if let Some(value) = original.get(field) {
                        next[field] = value.clone();
                    } else if let Some(fields) = next.as_object_mut() {
                        fields.remove(field);
                    }
                }
            }
        }
        *phase = next;
    }
    let changed = current != phases(board);
    if changed {
        board["phases"] = Value::Array(current);
    }
    changed
}

fn review_phases(board: &Value) -> (Option<String>, Option<String>, Option<String>) {
    let all = phases(board);
    let grants = |phase: &Value, tool: &str| {
        kind(phase) == "working"
            && phase
                .get("runner")
                .and_then(|r| r.get("context"))
                .and_then(Value::as_str)
                == Some("review")
            && array_contains(phase.get("tools"), tool)
    };
    let pr = all.iter().find(|p| grants(p, "factory_review_source"));
    let self_review = all.iter().find(|p| {
        (pr.is_none_or(|pr| !std::ptr::eq(*p, pr)))
            && grants(p, "factory_record_review_verdict")
            && !grants(p, "factory_review_source")
    });
    let build = self_review.and_then(|review| {
        all.iter().rev().find(|p| {
            kind(p) == "working"
                && !std::ptr::eq(*p, review)
                && !pr.is_some_and(|pr| std::ptr::eq(*p, pr))
                && array_contains(p.get("nextPhases"), key(review))
        })
    });
    (
        pr.map(|p| key(p).to_owned()),
        self_review.map(|p| key(p).to_owned()),
        build.map(|p| key(p).to_owned()),
    )
}

fn migrate_self_review(
    board: &mut Value,
    settings: Option<&RetiredSettings<'_>>,
) -> Result<bool, MigrationError> {
    let Some(settings) = settings else {
        return Ok(false);
    };
    if settings.self_review_enabled {
        return Ok(false);
    }
    let (pr, review, build) = review_phases(board);
    let Some(review) = review else {
        return Ok(false);
    };
    if board.get("key").and_then(Value::as_str) == Some("work")
        && CODE_WORK_PHASES.contains(&review.as_str())
    {
        return Ok(false);
    }
    let Some(occupied) = settings.occupied_phases else {
        return Err(MigrationError::OccupiedPhasesUnavailable);
    };
    if occupied.contains(&review) {
        return Ok(false);
    }
    if let Some(build) = build.as_deref() {
        if let Some(phase) = phases(board).iter().find(|p| key(p) == build) {
            if !pr
                .as_deref()
                .is_some_and(|pr| array_contains(phase.get("nextPhases"), pr))
            {
                return Ok(false);
            }
        } else {
            return Ok(false);
        }
    }
    if phases(board).iter().any(|p| {
        key(p) != review
            && p.get("nextPhases")
                .and_then(Value::as_array)
                .is_some_and(|moves| {
                    !moves.is_empty() && moves.iter().all(|m| m.as_str() == Some(&review))
                })
    }) {
        return Ok(false);
    }
    let output: Vec<Value> = phases(board)
        .iter()
        .filter(|p| key(p) != review)
        .map(|phase| {
            let mut next = phase.clone();
            if let Some(moves) = next.get_mut("nextPhases").and_then(Value::as_array_mut) {
                moves.retain(|m| m.as_str() != Some(&review));
            }
            next
        })
        .collect();
    board["phases"] = Value::Array(output);
    Ok(true)
}

fn migrate_auto_run(board: &mut Value, settings: Option<&RetiredSettings<'_>>) -> bool {
    if !settings.is_some_and(|s| s.auto_run_enabled) {
        return false;
    }
    let mut changed = false;
    let mut output = phases(board).to_vec();
    for phase in &mut output {
        if kind(phase) != "working"
            || (phase.get("autoStart").and_then(Value::as_bool) == Some(true)
                && phase.get("autoStartWhen").is_none_or(Value::is_null))
        {
            continue;
        }
        phase["autoStart"] = Value::Bool(true);
        phase["autoStartWhen"] = Value::Null;
        changed = true;
    }
    if changed {
        board["phases"] = Value::Array(output);
    }
    changed
}

fn migrate_outcomes(board: &mut Value) -> bool {
    let seed = work_seed();
    let mut output = phases(board).to_vec();
    for phase in &mut output {
        if kind(phase) != "working" {
            continue;
        }
        let phase_key = key(phase).to_owned();
        let mut next = phase.clone();
        if let Some(objective) = phase
            .get("runner")
            .and_then(|r| r.get("goal"))
            .and_then(|g| g.get("objective"))
            .and_then(Value::as_str)
        {
            let replacement = match objective {
                MOVE_OBJECTIVE_ONE => Some(BUILD_OBJECTIVE),
                MOVE_OBJECTIVE_TWO => Some(SELF_REVIEW_BUILD_OBJECTIVE),
                _ => None,
            };
            if let Some(replacement) = replacement {
                next["runner"]["goal"]["objective"] = replacement.into();
            }
        }
        let target = phases(&seed).iter().find(|p| key(p) == phase_key);
        let moves: Vec<String> = phase
            .get("nextPhases")
            .and_then(Value::as_array)
            .map(|v| {
                v.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_else(|| {
                phases(board)
                    .iter()
                    .filter(|p| key(p) != phase_key)
                    .map(|p| key(p).to_owned())
                    .collect()
            });
        let seed_moves: Vec<&str> = target
            .and_then(|p| p.get("nextPhases"))
            .and_then(Value::as_array)
            .map(|v| v.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let fits = if phase_key == "execute" {
            moves.len() == seed_moves.len()
                && seed_moves.iter().all(|m| moves.iter().any(|n| n == m))
        } else {
            target
                .and_then(|p| p.get("outcomes"))
                .and_then(Value::as_array)
                .is_some_and(|outcomes| {
                    outcomes.iter().all(|o| {
                        o.get("to")
                            .and_then(Value::as_str)
                            .is_some_and(|to| moves.iter().any(|m| m == to))
                    })
                })
        };
        let target_outcomes = target.and_then(|p| p.get("outcomes"));
        if phase
            .get("outcomes")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
            && target.is_some_and(|p| kind(p) == "working")
            && fits
            && let Some(outcomes) = target_outcomes
                .filter(|value| value.as_array().is_some_and(|items| !items.is_empty()))
        {
            next["outcomes"] = outcomes.clone();
        }
        *phase = next;
    }
    let changed = output != phases(board);
    if changed {
        board["phases"] = Value::Array(output);
    }
    changed
}

pub(super) fn migrate(
    key: &str,
    board: &mut Value,
    settings: Option<RetiredSettings<'_>>,
) -> Result<bool, MigrationError> {
    match key {
        RUNNERS => Ok(migrate_runners(board)),
        SELF_REVIEW => migrate_self_review(board, settings.as_ref()),
        AUTO_RUN => Ok(migrate_auto_run(board, settings.as_ref())),
        OUTCOMES => Ok(migrate_outcomes(board)),
        _ => Ok(false),
    }
}
