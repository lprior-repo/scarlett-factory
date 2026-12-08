//! Replays `tests/fixtures/board_original.json`, captured from the installed `dist/boards` under
//! Node 20 (see `rust/MAP.md`, factory-boards): each declaration's compiled board and flow, and each
//! refusal message, compared to the original's output.

use std::collections::BTreeMap;
use std::error::Error;

use factory_board_engine::board::{Board as EngineBoard, Boards as EngineBoards};
use factory_board_engine::phase_automation::{WorkItem, auto_approved_exit_tool};
use factory_board_engine::rule_group::FactRules;
use factory_boards::board_definition::board_definition_of;
use factory_boards::decl::{
    BoardDecl, Callable, EventRulesDecl, ExitToolDecl, Flag, GoalDecl, Handler, OutcomeDecl,
    PhaseDecl, RunnerDecl, SourceClosedDecl, ToolRuleDecl,
};
use factory_boards::stored_board::compile_stored_board;
use factory_boards::{Board, BoardFlow, Phase, board_flow};
use serde_json::{Map, Value, json};

#[path = "support/json.rs"]
pub mod support_json;

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<Value, Box<dyn Error>> {
    let text = include_str!("fixtures/board_original.json");
    Ok(serde_json::from_str(text)?)
}

fn str_of<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string `{key}`").into())
}

fn list_of(value: &Value, key: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let items = value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing list `{key}`"))?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("non-string in `{key}`").into())
        })
        .collect()
}

fn optional_string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn present<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|found| !found.is_null())
}

/// A declared boolean: `Bool` for a JSON boolean, `Other` for any other present value.
fn flag_of(value: &Value, key: &str) -> Option<Flag> {
    present(value, key).map(|found| match found {
        Value::Bool(on) => Flag::Bool(*on),
        _ => Flag::Other,
    })
}

/// A declared function. The capture encodes a JS function as `{ "__function": true }`.
fn callable_of(value: &Value, key: &str) -> Option<Callable> {
    present(value, key).map(|found| match found.get("__function") {
        Some(Value::Bool(true)) => Callable::Function,
        _ => Callable::Other,
    })
}

/// Reads one declaration as the original's `buildBoard` input. The board id is `id`, or `key` in
/// the seed cases; phases are an object keyed by phase, or a list of objects carrying `key`.
fn decl_from_json(value: &Value) -> Result<BoardDecl, Box<dyn Error>> {
    let id = value
        .get("id")
        .or_else(|| value.get("key"))
        .and_then(Value::as_str)
        .ok_or("missing board id")?;
    let phases = phases_of(value)?;
    let source_closed = match present(value, "sourceClosed") {
        None => None,
        Some(closed) => Some(SourceClosedDecl {
            completed: str_of(closed, "completed")?.to_owned(),
            canceled: str_of(closed, "canceled")?.to_owned(),
        }),
    };
    Ok(BoardDecl {
        id: id.to_owned(),
        name: optional_string(value, "name"),
        title: optional_string(value, "title"),
        description: optional_string(value, "description"),
        transition_policy: callable_of(value, "transitionPolicy"),
        initial_phase: str_of(value, "initialPhase")?.to_owned(),
        source_closed,
        phases,
        tools: tools_of(value),
        events: events_of(value),
    })
}

/// `tools`: each tool name maps to `{ onResult }`; any other key is kept as unknown.
fn tools_of(value: &Value) -> Option<Vec<ToolRuleDecl>> {
    let map = value.get("tools")?.as_object()?;
    Some(
        map.iter()
            .map(|(name, rule)| ToolRuleDecl {
                name: name.clone(),
                on_result: callable_of(rule, "onResult"),
                unknown_keys: rule
                    .as_object()
                    .is_some_and(|keys| keys.keys().any(|key| key != "onResult")),
            })
            .collect(),
    )
}

/// `events`: each integration maps event names to handlers; a non-object integration is `undefined`.
fn events_of(value: &Value) -> Option<Vec<EventRulesDecl>> {
    let map = value.get("events")?.as_object()?;
    Some(
        map.iter()
            .map(|(integration, handlers)| EventRulesDecl {
                integration: integration.clone(),
                handlers: handlers.as_object().map(|events| {
                    events
                        .iter()
                        .map(|(event, handler)| (event.clone(), handler_of(handler)))
                        .collect()
                }),
            })
            .collect(),
    )
}

fn handler_of(value: &Value) -> Option<Handler> {
    match value {
        Value::Null => Some(Handler::Null),
        Value::Object(_) if matches!(value.get("__function"), Some(Value::Bool(true))) => {
            Some(Handler::Function)
        }
        Value::Object(_) => Some(Handler::Other),
        _ => None,
    }
}

fn phases_of(value: &Value) -> Result<Vec<(String, PhaseDecl)>, Box<dyn Error>> {
    match value.get("phases").ok_or("missing phases")? {
        Value::Object(map) => map
            .iter()
            .map(|(key, phase)| Ok((key.clone(), phase_from_json(phase)?)))
            .collect(),
        Value::Array(items) => items
            .iter()
            .map(|phase| Ok((str_of(phase, "key")?.to_owned(), phase_from_json(phase)?)))
            .collect(),
        _ => Err("phases must be an object or a list".into()),
    }
}

/// An `exitTool` as declared: a string is the tool name, an object is read field by field, and any
/// other type is kept as unknown so the original's bad-form refusal applies.
fn exit_tool_of(value: &Value) -> Result<Option<ExitToolDecl>, Box<dyn Error>> {
    let Some(exit) = present(value, "exitTool") else {
        return Ok(None);
    };
    let decl = match exit {
        Value::String(id) => ExitToolDecl {
            id: id.clone(),
            ..ExitToolDecl::default()
        },
        Value::Object(map) => ExitToolDecl {
            id: map
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            auto_approve: flag_of(exit, "autoApprove"),
            auto_approve_when: map.get("autoApproveWhen").cloned(),
            unknown_keys: map
                .keys()
                .any(|key| !matches!(key.as_str(), "id" | "autoApprove" | "autoApproveWhen")),
        },
        _ => ExitToolDecl {
            unknown_keys: true,
            ..ExitToolDecl::default()
        },
    };
    Ok(Some(decl))
}

fn phase_from_json(value: &Value) -> Result<PhaseDecl, Box<dyn Error>> {
    let outcomes = match value.get("outcomes") {
        None => None,
        Some(list) => Some(
            list.as_array()
                .ok_or("outcomes must be a list")?
                .iter()
                .map(|outcome| {
                    Ok(OutcomeDecl {
                        key: str_of(outcome, "key")?.to_owned(),
                        label: optional_string(outcome, "label"),
                        to: str_of(outcome, "to")?.to_owned(),
                    })
                })
                .collect::<Result<Vec<_>, Box<dyn Error>>>()?,
        ),
    };
    Ok(PhaseDecl {
        name: optional_string(value, "name"),
        description: optional_string(value, "description"),
        title: optional_string(value, "title"),
        kind: str_of(value, "kind")?.to_owned(),
        next: optional_string(value, "next"),
        next_phases: if value.get("nextPhases").is_some() {
            list_of(value, "nextPhases")?
        } else {
            Vec::new()
        },
        role: optional_string(value, "role"),
        runner: value.get("runner").map(|runner| RunnerDecl {
            context: optional_string(runner, "context"),
            skill: optional_string(runner, "skill"),
            instructions: optional_string(runner, "instructions"),
            goal: runner.get("goal").map(|goal| GoalDecl {
                objective: optional_string(goal, "objective"),
                max_runs: goal.get("maxRuns").and_then(Value::as_f64),
            }),
        }),
        auto_start: value.get("autoStart").map(|found| match found {
            Value::Bool(on) => Flag::Bool(*on),
            _ => Flag::Other,
        }),
        auto_start_when: value.get("autoStartWhen").cloned(),
        exit_tool: exit_tool_of(value)?,
        tools: value
            .get("tools")
            .map(|_| list_of(value, "tools"))
            .transpose()?,
        outcomes,
        on_enter: present(value, "onEnter").is_some(),
        on_exit: present(value, "onExit").is_some(),
    })
}

/// `{ phase: title }`-free JSON of a flow, with the same keys the original omits.
fn flow_json(flow: &BoardFlow) -> Value {
    let mut out = serde_json::Map::new();
    out.insert("initialPhase".into(), json!(flow.initial_phase));
    if let Some(completed) = &flow.completed {
        out.insert(
            "completed".into(),
            json!({ "phase": completed.phase, "title": completed.title }),
        );
    }
    if let Some(canceled) = &flow.canceled {
        out.insert(
            "canceled".into(),
            json!({ "phase": canceled.phase, "title": canceled.title }),
        );
    }
    for (key, value) in [
        ("triage", &flow.triage),
        ("pullRequestReview", &flow.pull_request_review),
        ("selfReview", &flow.self_review),
        ("build", &flow.build),
        ("buildRole", &flow.build_role),
    ] {
        if let Some(value) = value {
            out.insert(key.into(), json!(value));
        }
    }
    Value::Object(out)
}

fn phase_json(board: &Board, key: &str) -> Result<Value, Box<dyn Error>> {
    let phase = board.phase(key).ok_or("phase missing")?;
    Ok(json!({
        "kind": phase.kind.as_str(),
        "name": phase.name,
        "nextPhases": phase.next_phases,
        "role": phase.role(),
        "autoStart": phase.auto_start,
        "tools": phase.tools,
    }))
}

fn compare_board(label: &str, expected: &Value, board: &Board) -> TestResult {
    compare_identity(label, expected, board)?;
    compare_transitions_and_roles(label, expected, board)?;
    compare_starts_and_flow(label, expected, board)
}

fn compare_identity(label: &str, expected: &Value, board: &Board) -> TestResult {
    let expected_phases = expected.get("phases").ok_or("expected phases")?;
    let mut phases = serde_json::Map::new();
    for phase in board.phases() {
        phases.insert(phase.key.clone(), phase_json(board, &phase.key)?);
    }
    assert_eq!(Value::Object(phases), *expected_phases, "{label}: phases");
    assert_eq!(board.id(), str_of(expected, "id")?, "{label}: id");
    assert_eq!(board.name(), str_of(expected, "name")?, "{label}: name");
    assert_eq!(
        board.initial_phase(),
        str_of(expected, "initialPhase")?,
        "{label}: initialPhase"
    );
    let closure = board
        .source_closed()
        .map(|closed| json!({ "completed": closed.completed, "canceled": closed.canceled }))
        .unwrap_or(Value::Null);
    assert_eq!(
        closure,
        expected.get("sourceClosed").cloned().unwrap_or(Value::Null),
        "{label}: sourceClosed"
    );
    Ok(())
}

fn compare_transitions_and_roles(label: &str, expected: &Value, board: &Board) -> TestResult {
    let keys: Vec<String> = board.phases().iter().map(|p| p.key.clone()).collect();
    let mut transitions = Vec::new();
    for from in &keys {
        for to in &keys {
            transitions.push(json!([from, to, board.allows_transition(from, to)]));
        }
    }
    assert_eq!(
        Value::Array(transitions),
        expected.get("transitions").cloned().unwrap_or(Value::Null),
        "{label}: transitions"
    );
    let role_for_phase: serde_json::Map<String, Value> = keys
        .iter()
        .map(|key| (key.clone(), json!(board.role_for_phase(key))))
        .collect();
    assert_eq!(
        Value::Object(role_for_phase),
        expected.get("roleForPhase").cloned().unwrap_or(Value::Null),
        "{label}: roleForPhase"
    );
    let roles: Vec<String> = expected
        .get("phaseForRole")
        .and_then(Value::as_object)
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    let phase_for_role: serde_json::Map<String, Value> = roles
        .iter()
        .map(|role| (role.clone(), json!(board.phase_for_role(role))))
        .collect();
    assert_eq!(
        Value::Object(phase_for_role),
        expected.get("phaseForRole").cloned().unwrap_or(Value::Null),
        "{label}: phaseForRole"
    );
    Ok(())
}

fn compare_starts_and_flow(label: &str, expected: &Value, board: &Board) -> TestResult {
    let keys: Vec<String> = board.phases().iter().map(|p| p.key.clone()).collect();
    let starts: serde_json::Map<String, Value> = keys
        .iter()
        .map(|key| {
            (
                key.clone(),
                json!(board.starts_automatically(key, None, &FactRules)),
            )
        })
        .collect();
    assert_eq!(
        Value::Object(starts),
        expected
            .get("startsAutomatically")
            .cloned()
            .unwrap_or(Value::Null),
        "{label}: startsAutomatically"
    );
    assert_eq!(
        flow_json(&board_flow(board)),
        expected.get("flow").cloned().unwrap_or(Value::Null),
        "{label}: flow"
    );
    Ok(())
}

#[test]
fn captured_boards_compile_and_resolve_to_the_original_output() -> TestResult {
    let fixture = fixture()?;
    let boards = fixture
        .get("boards")
        .and_then(Value::as_array)
        .ok_or("missing boards")?;
    for entry in boards {
        let label = str_of(entry, "label")?;
        let decl = decl_from_json(entry.get("decl").ok_or("missing decl")?)?;
        let board = Board::define(&decl)?;
        let expected = entry.get("expected").ok_or("missing expected")?;
        compare_board(label, expected, &board)?;
    }
    Ok(())
}

#[test]
fn captured_refusals_match_the_original_message() -> TestResult {
    let fixture = fixture()?;
    let errors = fixture
        .get("errors")
        .and_then(Value::as_array)
        .ok_or("missing errors")?;
    for entry in errors {
        let label = str_of(entry, "label")?;
        let decl = decl_from_json(entry.get("decl").ok_or("missing decl")?)?;
        let expected = entry.get("error").ok_or("missing error")?;
        let refusal = match Board::define(&decl) {
            Ok(_) => {
                return Err(format!("{label}: accepted a declaration the original refuses").into());
            }
            Err(error) => error,
        };
        assert_eq!(
            refusal.message(),
            str_of(expected, "message")?,
            "{label}: refusal message"
        );
    }
    Ok(())
}

fn pick(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .map(|key| {
                (
                    (*key).to_owned(),
                    value.get(*key).cloned().unwrap_or(Value::Null),
                )
            })
            .collect(),
    )
}

fn phase_summary(phase: &Phase) -> Value {
    let mut out = pick(
        &json!({
            "kind": phase.kind.as_str(),
            "name": phase.name,
            "nextPhases": phase.next_phases,
            "role": phase.role(),
            "autoStart": phase.auto_start,
        }),
        &["kind", "name", "nextPhases", "role", "autoStart"],
    );
    if let (Some(condition), Some(map)) = (&phase.auto_start_when, out.as_object_mut()) {
        map.insert("autoStartWhen".to_owned(), condition.clone());
    }
    if let (Some(tool), Some(map)) = (&phase.exit_tool, out.as_object_mut()) {
        let mut exit_tool = json!({ "id": tool.id, "autoApprove": tool.auto_approve });
        if let Some(condition) = &tool.auto_approve_when
            && let Some(fields) = exit_tool.as_object_mut()
        {
            fields.insert("autoApproveWhen".to_owned(), condition.clone());
        }
        map.insert("exitTool".to_owned(), exit_tool);
    }
    out
}

/// The original's output for a gap case, compared on the fields the port models.
fn compare_gap_success(
    label: &str,
    expected: &Value,
    board: &Board,
    warnings: &Value,
) -> TestResult {
    let expected_phases = expected
        .get("phases")
        .and_then(Value::as_object)
        .ok_or("expected phases")?;
    for phase in board.phases() {
        let want = expected_phases
            .get(&phase.key)
            .ok_or_else(|| format!("{label}: unexpected phase {}", phase.key))?;
        let mut got = phase_summary(phase);
        let mut expect = pick(
            want,
            &[
                "kind",
                "name",
                "nextPhases",
                "role",
                "autoStart",
                "autoStartWhen",
                "exitTool",
            ],
        );
        if let Some(exit) = want.get("exitTool").filter(|exit| !exit.is_null()) {
            let mut expected_exit = pick(exit, &["id", "autoApprove"]);
            if let Some(condition) = present(exit, "autoApproveWhen")
                && let Some(fields) = expected_exit.as_object_mut()
            {
                fields.insert("autoApproveWhen".to_owned(), condition.clone());
            }
            expect["exitTool"] = expected_exit;
        }
        for field in ["role", "autoStart", "autoStartWhen", "exitTool"] {
            if expect[field].is_null() {
                expect.as_object_mut().map(|map| map.remove(field));
                got.as_object_mut().map(|map| map.remove(field));
            }
        }
        assert_eq!(got, expect, "{label}: phase {}", phase.key);
    }
    assert_eq!(
        flow_json(&board_flow(board)),
        expected.get("flow").cloned().unwrap_or(Value::Null),
        "{label}: flow"
    );
    assert_eq!(
        Value::Array(board.notices().iter().map(|n| json!(n)).collect()),
        *warnings,
        "{label}: warnings"
    );
    Ok(())
}

#[test]
fn gap_cases_match_the_original() -> TestResult {
    let text = include_str!("fixtures/board_gaps.json");
    let fixture: Value = serde_json::from_str(text)?;
    let cases = fixture
        .get("cases")
        .and_then(Value::as_array)
        .ok_or("missing cases")?;
    for case in cases {
        let label = str_of(case, "label")?;
        let decl = decl_from_json(case.get("input").ok_or("missing input")?)?;
        let expected = case.get("result").ok_or("missing result")?;
        let outcome = Board::define(&decl);
        if expected.get("ok") == Some(&Value::Bool(true)) {
            let board = outcome?;
            let warnings = case.get("warnings").ok_or("missing warnings")?;
            compare_gap_success(label, expected, &board, warnings)?;
            continue;
        }
        let refusal = match outcome {
            Ok(_) => {
                return Err(format!("{label}: accepted a declaration the original refuses").into());
            }
            Err(error) => error,
        };
        let message = str_of(expected, "message")?;
        assert_eq!(refusal.message(), message, "{label}: refusal message");
    }
    Ok(())
}

fn engine_boards(definition: &Value) -> Result<EngineBoards, Box<dyn Error>> {
    let phase_rows = definition
        .get("phases")
        .and_then(Value::as_array)
        .ok_or("definition phases must be an array")?;
    let phases = phase_rows
        .iter()
        .map(|phase| Ok::<_, Box<dyn Error>>((str_of(phase, "key")?.to_owned(), phase.clone())))
        .collect::<Result<Map<String, Value>, Box<dyn Error>>>()?;
    let key = str_of(definition, "key")?.to_owned();
    Ok(BTreeMap::from([(key, EngineBoard::new(phases))]))
}

fn auto_approval(definition: &Value, facts: &Value) -> Result<Value, Box<dyn Error>> {
    let boards = engine_boards(definition)?;
    let facts = facts.as_object().ok_or("facts must be an object")?;
    let item = WorkItem {
        board: Some(str_of(definition, "key")?.to_owned()),
        stages: vec!["work".to_owned()],
        stage_history: Vec::new(),
        metadata: Map::new(),
    };
    Ok(auto_approved_exit_tool(&boards, &item, facts, &FactRules)
        .map_or(Value::Null, |tool| Value::String(tool.to_owned())))
}

fn input_with_exit_tool(input: &Value, exit_tool: &Value) -> Result<Value, Box<dyn Error>> {
    let mut candidate = input.clone();
    let phases = candidate
        .get_mut("phases")
        .and_then(Value::as_object_mut)
        .ok_or("input phases must be an object")?;
    let work = phases
        .get_mut("work")
        .and_then(Value::as_object_mut)
        .ok_or("input work phase must be an object")?;
    work.insert("exitTool".to_owned(), exit_tool.clone());
    Ok(candidate)
}

fn compare_exit_runtime(definition: &Value, rows: &[Value]) -> TestResult {
    for row in rows {
        let actual = auto_approval(
            definition,
            row.get("facts").ok_or("runtime row needs facts")?,
        )?;
        let expected = row.get("expect").ok_or("runtime row needs expect")?;
        let label = str_of(row, "name")?;
        assert_eq!(&actual, expected, "{label}: auto-approved exit tool");
    }
    Ok(())
}

fn compare_exit_gates(input: &Value, cases: &[Value], facts: &Value) -> TestResult {
    for case in cases {
        let exit_tool = case.get("exitTool").ok_or("gate case needs exitTool")?;
        let candidate = input_with_exit_tool(input, exit_tool)?;
        let board = Board::define(&decl_from_json(&candidate)?)?;
        let auto_approve = board
            .phase("work")
            .and_then(|phase| phase.exit_tool.as_ref())
            .map(|tool| tool.auto_approve)
            .ok_or("compiled work exit tool missing")?;
        assert_eq!(
            auto_approve,
            case.get("autoApprove")
                .and_then(Value::as_bool)
                .ok_or("gate case needs autoApprove")?,
            "{}: normalized autoApprove",
            str_of(case, "name")?
        );
        let definition = support_json::definition_json(&board_definition_of(&board));
        let actual = auto_approval(&definition, facts)?;
        assert_eq!(
            &actual,
            case.get("expect").ok_or("gate case needs expect")?,
            "{}: auto-approved exit tool",
            str_of(case, "name")?
        );
    }
    Ok(())
}

fn compare_exit_refusals(input: &Value, cases: &[Value]) -> TestResult {
    for case in cases {
        let exit_tool = case.get("exitTool").ok_or("refusal case needs exitTool")?;
        let candidate = input_with_exit_tool(input, exit_tool)?;
        let refusal = match Board::define(&decl_from_json(&candidate)?) {
            Ok(_) => {
                return Err(
                    format!("{}: accepted invalid exit rule", str_of(case, "name")?).into(),
                );
            }
            Err(error) => error,
        };
        assert_eq!(
            refusal.message(),
            str_of(case, "message")?,
            "{}: refusal message",
            str_of(case, "name")?
        );
    }
    Ok(())
}

#[test]
fn exit_tool_auto_approve_matches_original_and_round_trips() -> TestResult {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/exit_tool_auto_approve.json"))?;
    let input = fixture.get("input").ok_or("fixture needs input")?;
    let board = Board::define(&decl_from_json(input)?)?;
    let expected_condition = fixture
        .pointer("/definition/phases/1/exitTool/autoApproveWhen")
        .ok_or("fixture needs normalized exit condition")?;
    let exit = board
        .phase("work")
        .and_then(|phase| phase.exit_tool.as_ref())
        .ok_or("compiled work phase needs exit tool")?;
    assert!(exit.auto_approve);
    assert_eq!(exit.auto_approve_when.as_ref(), Some(expected_condition));
    let definition = support_json::definition_json(&board_definition_of(&board));
    let expected_definition = fixture
        .get("definition")
        .ok_or("fixture needs definition")?;
    assert_eq!(
        &definition, expected_definition,
        "normalized definition matches the original"
    );

    let stored = support_json::stored_of(expected_definition)
        .map_err(|error| format!("captured definition: {error}"))?;
    let restored =
        compile_stored_board(&stored, None).map_err(|error| error.message().to_owned())?;
    let round_trip = support_json::definition_json(&board_definition_of(&restored));
    assert_eq!(
        &round_trip,
        fixture.get("roundTrip").ok_or("fixture needs roundTrip")?,
        "stored board round-trip matches the original"
    );

    let runtime = fixture
        .get("runtime")
        .and_then(Value::as_array)
        .ok_or("fixture runtime must be an array")?;
    compare_exit_runtime(&definition, runtime)?;
    compare_exit_runtime(&round_trip, runtime)?;
    let matching_facts = runtime
        .iter()
        .find(|row| row.get("name").and_then(Value::as_str) == Some("matching"))
        .and_then(|row| row.get("facts"))
        .ok_or("fixture needs matching facts")?;
    compare_exit_gates(
        input,
        fixture
            .get("gates")
            .and_then(Value::as_array)
            .ok_or("fixture gates must be an array")?,
        matching_facts,
    )?;
    compare_exit_refusals(
        input,
        fixture
            .get("refusals")
            .and_then(Value::as_array)
            .ok_or("fixture refusals must be an array")?,
    )
}

fn conditional_board_capture() -> Result<(Board, Value), Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/board_gaps.json"))?;
    let case = fixture
        .get("cases")
        .and_then(Value::as_array)
        .and_then(|cases| {
            cases
                .iter()
                .find(|case| case.get("label").and_then(Value::as_str) == Some("start_when_ok"))
        })
        .ok_or("missing start_when_ok capture")?;
    let decl = decl_from_json(case.get("input").ok_or("missing input")?)?;
    let condition = case
        .get("result")
        .and_then(|result| result.get("phases"))
        .and_then(|phases| phases.get("work"))
        .and_then(|phase| phase.get("autoStartWhen"))
        .cloned()
        .ok_or("missing captured condition")?;
    Ok((Board::define(&decl)?, condition))
}

#[test]
fn conditioned_auto_start_matches_facts_and_survives_storage_round_trip() -> TestResult {
    let (board, condition) = conditional_board_capture()?;
    assert_eq!(
        board
            .phase("work")
            .and_then(|phase| phase.auto_start_when.as_ref()),
        Some(&condition),
        "definition retains the normalized condition"
    );
    let matching = json!({ "item.labels": ["ready"] });
    let non_matching = json!({ "item.labels": ["other"] });
    let matching_facts = matching
        .as_object()
        .ok_or("matching facts must be an object")?;
    let non_matching_facts = non_matching
        .as_object()
        .ok_or("non-matching facts must be an object")?;
    assert!(board.starts_automatically("work", Some(matching_facts), &FactRules));
    assert!(!board.starts_automatically("work", Some(non_matching_facts), &FactRules));
    assert!(!board.starts_automatically("work", None, &FactRules));

    let stored = board_definition_of(&board);
    let stored_condition = stored
        .phases
        .iter()
        .find(|phase| phase.key == "work")
        .and_then(|phase| phase.auto_start_when.as_ref())
        .ok_or("stored phase lost the condition")?;
    assert_eq!(
        stored_condition, &condition,
        "stored definition retains condition"
    );
    let restored = compile_stored_board(&stored, None)?;
    assert_eq!(
        restored
            .phase("work")
            .and_then(|phase| phase.auto_start_when.as_ref()),
        Some(&condition),
        "restored definition retains the condition"
    );
    assert!(restored.starts_automatically("work", Some(matching_facts), &FactRules));
    assert!(!restored.starts_automatically("work", Some(non_matching_facts), &FactRules));
    Ok(())
}
