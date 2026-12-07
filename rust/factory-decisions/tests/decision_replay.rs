//! Replays `decisions_original.json`, captured from the original JS (`@mastra/factory`
//! `dist/work-items/decision-actions.js`, `dist/rules/decision-applicability.js`).
//! Capture method: see rust/MAP.md ("factory-decisions").

#[path = "common/board.rs"]
mod board;
mod common;

use board::{BoardTable, record, siblings, work_item};
use chrono::{TimeZone, Utc};
use common::{TestResult, cases, check, opt_text, parse_fixture, text};
use factory_decisions::applicability::{Decided, decision_overtaken, overtaken_decision_ids};
use factory_decisions::decision::{DecisionRecord, decision_retryable, skill_decision_role};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/decisions_original.json");

fn fixture() -> Result<Value, String> {
    parse_fixture(FIXTURE)
}

fn bare_record(status: &str, failure_code: Option<&str>) -> DecisionRecord {
    DecisionRecord {
        id: "d1".to_owned(),
        evaluation_id: "e1".to_owned(),
        work_item_id: Some("w1".to_owned()),
        status: status.to_owned(),
        failure_code: failure_code.map(str::to_owned),
        attempts: 1,
        created_at: Utc
            .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
            .single()
            .unwrap_or_default(),
        updated_at: Utc
            .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
            .single()
            .unwrap_or_default(),
        completed_at: None,
        last_error: None,
        decision: Value::Null,
    }
}

#[test]
fn replay_decision_retryable() -> TestResult {
    let doc = fixture()?;
    for case in cases(&doc["decisionRetryable"])? {
        let status = text(case, "status")?;
        let code = opt_text(case, "failureCode");
        let record = bare_record(status, code.as_deref());
        if case.get("error").is_some() {
            // Original throws TypeError for a code outside the known failure set.
            let refused = decision_retryable(&record, false).is_err();
            check(&format!("{status}/{code:?} refuses"), refused, true)?;
            continue;
        }
        let overtaken = case
            .get("overtaken")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let got = decision_retryable(&record, overtaken).map_err(|error| error.0)?;
        check(
            &format!("{status}/{code:?}/{overtaken}"),
            got,
            case["result"] == true,
        )?;
    }
    Ok(())
}

#[test]
fn replay_skill_decision_role() -> TestResult {
    let doc = fixture()?;
    for case in cases(&doc["skillDecisionRole"])? {
        let got = skill_decision_role(&case["decision"]).map(str::to_owned);
        check("skillDecisionRole", got, opt_text(case, "result"))?;
    }
    Ok(())
}

#[test]
fn replay_decision_overtaken() -> TestResult {
    let doc = fixture()?;
    for case in cases(&doc["decisionOvertaken"])? {
        let name = text(case, "name")?;
        let rec = record(&case["record"])?;
        let item = match case.get("item") {
            None | Some(Value::Null) => None,
            Some(raw) => Some(work_item(raw)?),
        };
        let boards = BoardTable::from_json(&case["semantics"])?;
        let skill = rec.decision.get("skillName").and_then(Value::as_str);
        let decided = Decided {
            created_at: rec.created_at,
            evaluation_id: &rec.evaluation_id,
            role: text(case, "role")?,
            skill,
        };
        let got = decision_overtaken(
            &boards,
            item.as_ref(),
            decided,
            &siblings(case.get("siblings"))?,
        );
        check(name, got, case["result"] == true)?;
    }
    Ok(())
}

#[test]
fn replay_overtaken_decision_ids() -> TestResult {
    let doc = fixture()?;
    let boards = BoardTable::from_json(&doc["stageSemantics"])?;
    for case in cases(&doc["overtakenDecisionIds"])? {
        let name = text(case, "name")?;
        let items = case["items"]
            .as_array()
            .ok_or_else(|| "missing items".to_owned())?
            .iter()
            .map(work_item)
            .collect::<Result<Vec<_>, _>>()?;
        let records = case["records"]
            .as_array()
            .ok_or_else(|| "missing records".to_owned())?
            .iter()
            .map(record)
            .collect::<Result<Vec<_>, _>>()?;
        let got = overtaken_decision_ids(&boards, &items, &[], &records);
        let want: Vec<String> = cases(&case["result"])?
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        check(name, got, want)?;
    }
    Ok(())
}
