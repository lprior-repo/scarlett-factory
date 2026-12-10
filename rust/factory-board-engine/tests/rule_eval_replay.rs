//! Replays the rule evaluator (`explainRuleGroup`, `evaluateRuleGroup`, `testsField` in
//! `@mastra/factory`'s factory-contract), captured by calling the original JavaScript (node 24)
//! on each group and fact map. Every row's `expect` and `tests` are the original's exact output.

use std::error::Error;

use factory_board_engine::rule_eval::{
    RuleGroup, evaluate_rule_group, explain_rule_group, tests_field,
};
use serde::Deserialize;
use serde_json::{Map, Value};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/rule_eval.json");

#[derive(Deserialize)]
struct Expect {
    matched: bool,
    failed: Value,
}

#[derive(Deserialize)]
struct Row {
    name: String,
    group: Option<RuleGroup>,
    facts: Map<String, Value>,
    expect: Expect,
    tests: Map<String, Value>,
}

#[test]
fn rule_groups_match_the_original() -> TestResult {
    let rows: Vec<Row> = serde_json::from_str(FIXTURE)?;
    for row in rows {
        let explanation = explain_rule_group(row.group.as_ref(), &row.facts);
        let failed = serde_json::to_value(&explanation.failed)?;
        if explanation.matched != row.expect.matched || failed != row.expect.failed {
            return Err(
                format!("{}: explain got {} {failed}", row.name, explanation.matched).into(),
            );
        }
        if evaluate_rule_group(row.group.as_ref(), &row.facts) != row.expect.matched {
            return Err(format!("{}: evaluate disagrees with explain", row.name).into());
        }
        for (field, expect) in &row.tests {
            let got = tests_field(row.group.as_ref(), field);
            if Value::Bool(got) != *expect {
                return Err(format!("{}: tests {field} got {got}", row.name).into());
            }
        }
    }
    Ok(())
}
