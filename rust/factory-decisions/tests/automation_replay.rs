//! Replays automation-run ingress cases captured from the original JS
//! (`@mastra/factory` `dist/routes/automation-runs.js`, `dist/rules/board-seats.js`,
//! `dist/routes/contracts.js`, `dist/routes/decision-wire.js`). Capture method: rust/MAP.md.

mod common;

use std::cell::RefCell;

use common::{TestResult, cases, check, opt_text, parse_fixture, text};
use factory_decisions::automation_run::{
    AutomationRunStore, BoardSeats, CommitInput, CommitOutcome, InvokeSkill, RunAuditEvent,
    RunAuditSink, RunContext, RunRequest, WorkItemRef, board_seats_role, handle_automation_run,
    parse_run_body, replay_matches_request,
};
use factory_decisions::query::{RawDecisionQuery, parse_decision_query};
use serde_json::{Value, json};

const AUTOMATION: &str = include_str!("fixtures/automation_original.json");
const HANDLER: &str = include_str!("fixtures/automation_handler.json");
const ITEM_ID: &str = "3f2a1b4c-0000-4000-8000-0000000000bb";

/// One recorder plays the store, seats and audit sink. `log` keeps commit calls and audit events in
/// call order, as the captured `audits` list does.
struct Recorder {
    commit: Value,
    log: RefCell<Vec<Value>>,
}

impl AutomationRunStore for Recorder {
    fn work_item(&self, work_item_id: &str) -> Result<Option<WorkItemRef>, String> {
        Ok((work_item_id == ITEM_ID).then(|| WorkItemRef {
            id: ITEM_ID.to_owned(),
            title: "Build the thing".to_owned(),
            board_id: "work".to_owned(),
        }))
    }

    fn commit_rule_evaluation(&self, input: &CommitInput) -> Result<CommitOutcome, String> {
        self.log.borrow_mut().push(json!([
            "commit",
            input.ingress_identity,
            input.expected_revision
        ]));
        let result = self.commit.get("result").cloned().unwrap_or(Value::Null);
        match text(&self.commit, "status")? {
            "committed" => Ok(CommitOutcome::Committed(result)),
            "replayed" => Ok(CommitOutcome::Replayed(result)),
            "stale" => Ok(CommitOutcome::Stale),
            "missing" => Ok(CommitOutcome::Missing),
            other => Err(format!("unknown commit status {other}")),
        }
    }
}

impl RunAuditSink for Recorder {
    fn record(&self, event: RunAuditEvent) -> Result<(), String> {
        self.log
            .borrow_mut()
            .push(json!(["audit", event.idempotency_key]));
        Ok(())
    }
}

/// Seat facts captured in `facts`; `null` means the board is unknown.
struct Seats {
    facts: Value,
}

impl BoardSeats for Seats {
    fn has_work_lane(&self, _board_id: &str, role: &str) -> Option<bool> {
        let _ = role;
        self.facts.get("hasWorkLane").and_then(Value::as_bool)
    }

    fn working_contexts(&self, _board_id: &str) -> Option<Vec<String>> {
        self.facts.get("workingContexts")?.as_array().map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
    }
}

/// Seats resolved from the recorded `boardSeatsRole` cases. The handler fixture ran against the
/// real `work` board, so each role's seat comes from the case captured for that role.
struct FixtureSeats {
    cases: Vec<Value>,
}

impl FixtureSeats {
    fn case(&self, board_id: &str, role: &str) -> Option<&Value> {
        self.cases.iter().find(|case| {
            case["input"]["boardId"] == board_id
                && (role.is_empty() || case["input"]["role"] == role)
                && !case["facts"].is_null()
        })
    }
}

impl BoardSeats for FixtureSeats {
    fn has_work_lane(&self, board_id: &str, role: &str) -> Option<bool> {
        self.case(board_id, role)?["facts"]["hasWorkLane"].as_bool()
    }

    fn working_contexts(&self, board_id: &str) -> Option<Vec<String>> {
        self.case(board_id, "")?["facts"]["workingContexts"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
    }
}

fn request_wire(request: &RunRequest) -> Value {
    let mut object = json!({
        "requestId": request.request_id,
        "expectedRevision": request.expected_revision,
        "role": request.role,
        "skillName": request.skill_name,
    });
    if let (Some(arguments), Some(map)) = (&request.arguments, object.as_object_mut()) {
        map.insert("arguments".to_owned(), json!(arguments));
    }
    object
}

#[test]
fn replay_automation_run_body() -> TestResult {
    let doc = parse_fixture(AUTOMATION)?;
    for case in cases(&doc["automationRunBody"])? {
        let name = text(case, "name")?;
        let parsed = parse_run_body(&case["body"]);
        if case["success"] == true {
            let request = parsed.ok_or_else(|| format!("{name}: rejected"))?;
            check(name, request_wire(&request), case["data"].clone())?;
        } else {
            check(&format!("{name} rejected"), parsed.is_none(), true)?;
        }
    }
    Ok(())
}

#[test]
fn replay_board_seats_role() -> TestResult {
    let doc = parse_fixture(AUTOMATION)?;
    for case in cases(&doc["boardSeatsRole"])? {
        let name = text(case, "name")?;
        let seats = Seats {
            facts: case["facts"].clone(),
        };
        let board = text(&case["input"], "boardId")?;
        let role = text(&case["input"], "role")?;
        check(
            name,
            board_seats_role(&seats, board, role),
            case["result"] == true,
        )?;
    }
    Ok(())
}

#[test]
fn replay_decision_query() -> TestResult {
    let doc = parse_fixture(AUTOMATION)?;
    for case in cases(&doc["decisionQuery"])? {
        let name = text(case, "name")?;
        let input = &case["input"];
        let raw = RawDecisionQuery {
            statuses: opt_text(input, "statuses"),
            limit: opt_text(input, "limit"),
            before: opt_text(input, "before"),
        };
        let parsed = parse_decision_query(&raw);
        if case["success"] == true {
            let query = parsed.map_err(|_| format!("{name}: rejected cursor"))?;
            check(name, query.to_json(), case["data"].clone())?;
        } else {
            check(&format!("{name} rejected"), parsed.is_err(), true)?;
        }
    }
    Ok(())
}

#[test]
fn replay_replay_matches_request() -> TestResult {
    let doc = parse_fixture(AUTOMATION)?;
    for case in cases(&doc["replayMatchesRequest"])? {
        let name = text(case, "name")?;
        let input = &case["input"];
        let request = &input["request"];
        let invoke = InvokeSkill {
            idempotency_key: text(request, "idempotencyKey")?.to_owned(),
            role: text(request, "role")?.to_owned(),
            skill_name: text(request, "skillName")?.to_owned(),
            arguments: opt_text(request, "arguments"),
        };
        let item_id = text(input, "itemId")?;
        let got = replay_matches_request(&input["result"], item_id, &invoke);
        check(name, got, case["result"] == true)?;
    }
    Ok(())
}

fn doc_seats() -> Result<Value, String> {
    Ok(parse_fixture(AUTOMATION)?["boardSeatsRole"].clone())
}

#[test]
fn replay_automation_handler() -> TestResult {
    let cases: Vec<Value> = parse_fixture(HANDLER)?
        .as_array()
        .cloned()
        .ok_or_else(|| "handler fixture is not an array".to_owned())?;
    for case in &cases {
        let name = text(case, "name")?;
        let recorder = Recorder {
            commit: case.get("commit").cloned().unwrap_or(Value::Null),
            log: RefCell::new(Vec::new()),
        };
        let seats = FixtureSeats {
            cases: cases_list(&doc_seats()?)?,
        };
        let context = RunContext {
            store: &recorder,
            seats: &seats,
            audit: &recorder,
        };
        let response = handle_automation_run(&context, ITEM_ID, Some(&case["body"]))
            .map_err(|error| format!("{name}: {error}"))?;
        check(
            &format!("{name} status"),
            u64::from(response.status),
            case["status"].as_u64().unwrap_or_default(),
        )?;
        check(
            &format!("{name} body"),
            response.body,
            case["response"].clone(),
        )?;
        let log = recorder.log.borrow().clone();
        let want = cases_list(&case["audits"])?;
        check(&format!("{name} log"), log, want)?;
    }
    Ok(())
}

fn cases_list(value: &Value) -> Result<Vec<Value>, String> {
    value
        .as_array()
        .cloned()
        .ok_or_else(|| "audits is not an array".to_owned())
}
