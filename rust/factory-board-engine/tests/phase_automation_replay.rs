//! Replays `boards/phase-automation.js` outcomes captured from the original (node 20) against
//! the Rust port. Rule verdicts come from the captured `rules` table; any lookup miss fails.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::error::Error;

use factory_board_engine::board::{Board, Boards, RuleEvaluator};
use factory_board_engine::card_facts::card_rule_facts;
use factory_board_engine::phase_automation::{
    Decision, StageEntry, WorkItem, auto_approved_exit_tool, exit_tool_succeeded,
    starts_in_auto_phase,
};
use serde_json::{Map, Value};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/phase_automation.json");

/// Looks up captured verdicts by (group, facts) and counts lookups the table cannot answer.
struct Replay<'a> {
    rules: &'a [Value],
    misses: Cell<usize>,
}

impl RuleEvaluator for Replay<'_> {
    fn matches(&self, group: &Value, facts: &Map<String, Value>) -> bool {
        let found = self.rules.iter().find(|rule| {
            rule.get("group") == Some(group)
                && rule.get("facts").and_then(Value::as_object) == Some(facts)
        });
        match found
            .and_then(|rule| rule.get("matched"))
            .and_then(Value::as_bool)
        {
            Some(matched) => matched,
            None => {
                self.misses.set(self.misses.get() + 1);
                false
            }
        }
    }
}

fn text<'v>(value: &'v Value, key: &str) -> Result<&'v str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string `{key}`").into())
}

fn boards_of(value: &Value) -> Result<Boards, Box<dyn Error>> {
    let object = value.as_object().ok_or("boards must be an object")?;
    let mut boards = BTreeMap::new();
    for (id, phases) in object {
        let phases = phases.as_object().ok_or("phases must be an object")?;
        boards.insert(id.clone(), Board::new(phases.clone()));
    }
    Ok(boards)
}

fn item_of(value: &Value) -> Result<WorkItem, Box<dyn Error>> {
    let stages = value
        .get("stages")
        .and_then(Value::as_array)
        .ok_or("stages must be an array")?
        .iter()
        .map(|stage| {
            stage
                .as_str()
                .map(str::to_owned)
                .ok_or("stage must be a string")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let stage_history = value
        .get("stageHistory")
        .and_then(Value::as_array)
        .ok_or("stageHistory must be an array")?
        .iter()
        .map(|entry| {
            Ok(StageEntry {
                stage: text(entry, "stage")?.to_owned(),
                entered_at: text(entry, "enteredAt")?.to_owned(),
                open: entry.get("exitedAt").is_none(),
            })
        })
        .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
    Ok(WorkItem {
        board: value
            .get("board")
            .and_then(Value::as_str)
            .map(str::to_owned),
        stages,
        stage_history,
        metadata: value
            .get("metadata")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
    })
}

/// The facts `phase-automation.js` reads through `cardRuleFacts(item)`, computed from the card
/// and checked against the facts the original recorded for the same card.
fn facts_of(row: &Value) -> Result<Map<String, Value>, Box<dyn Error>> {
    let expected = row
        .get("facts")
        .and_then(Value::as_object)
        .ok_or("row lacks facts")?;
    let facts = card_rule_facts(row.get("item").ok_or("row lacks item")?)?;
    if &facts != expected {
        return Err(format!("card facts {facts:?} differ from original {expected:?}").into());
    }
    Ok(facts)
}

fn rows() -> Result<Vec<Value>, Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let rows = fixture
        .get("phaseAutomation")
        .and_then(Value::as_array)
        .ok_or("fixture lacks phaseAutomation")?;
    Ok(rows.clone())
}

fn rule_table() -> Result<Vec<Value>, Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    Ok(fixture
        .get("rules")
        .and_then(Value::as_array)
        .ok_or("fixture lacks rules")?
        .clone())
}

fn replay_row(row: &Value, rules: &Replay<'_>) -> Result<Value, Box<dyn Error>> {
    let boards = boards_of(row.get("boards").ok_or("row lacks boards")?)?;
    let item = item_of(row.get("item").ok_or("row lacks item")?)?;
    let decision = row.get("decision").filter(|value| !value.is_null());
    let name = text(row, "fn")?;
    Ok(match name {
        "exitToolSucceeded" => {
            let decision = decision.ok_or("exitToolSucceeded needs a decision")?;
            Value::Bool(exit_tool_succeeded(
                &item,
                text(decision, "stage")?,
                text(decision, "tool")?,
            ))
        }
        "startsInAutoPhase" => {
            let decision = decision.ok_or("startsInAutoPhase needs a decision")?;
            let decision = match text(decision, "type")? {
                "transition" => Decision::Transition {
                    board: text(decision, "board")?,
                    stage: text(decision, "stage")?,
                },
                "invokeSkill" => Decision::InvokeSkill {
                    role: text(decision, "role")?,
                },
                other => return Err(format!("unknown decision type {other}").into()),
            };
            let facts = facts_of(row)?;
            Value::Bool(starts_in_auto_phase(
                &boards, &item, decision, &facts, rules,
            ))
        }
        "autoApprovedExitTool" => {
            match auto_approved_exit_tool(&boards, &item, &facts_of(row)?, rules) {
                Some(id) => Value::String(id.to_owned()),
                None => Value::Null,
            }
        }
        other => return Err(format!("unknown fn {other}").into()),
    })
}

#[test]
fn phase_automation_matches_original_outcomes() -> TestResult {
    let table = rule_table()?;
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for row in rows()? {
        let replay = Replay {
            rules: &table,
            misses: Cell::new(0),
        };
        let got = replay_row(&row, &replay)?;
        let expect = row.get("expect").ok_or("row lacks expect")?;
        if replay.misses.get() != 0 {
            failures.push(format!(
                "{}: {} rule lookups missed",
                text(&row, "name")?,
                replay.misses.get()
            ));
        }
        if &got != expect {
            failures.push(format!(
                "{}: got {got}, expected {expect}",
                text(&row, "name")?
            ));
        }
        checked += 1;
    }
    if checked == 0 {
        return Err("fixture has no rows".into());
    }
    if !failures.is_empty() {
        return Err(format!("{checked} rows; failures: {failures:#?}").into());
    }
    Ok(())
}
