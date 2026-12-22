use serde_json::{Map, Value};

use crate::board_engine::board::RuleEvaluator;
use crate::board_engine::rules;

#[derive(Debug, Clone, PartialEq)]
pub struct Explanation {
    pub matched: bool,
    pub failed: Vec<Value>,
}

pub struct JsRuleEvaluator;

impl RuleEvaluator for JsRuleEvaluator {
    fn matches(&self, group: &Value, facts: &Map<String, Value>) -> bool {
        evaluate_rule_group(Some(group), facts)
    }
}

pub fn evaluate_rule_group(group: Option<&Value>, facts: &Map<String, Value>) -> bool {
    rules::evaluate_rule_group_with_absent_conditions(group, facts, true)
}

pub fn explain_rule_group(group: Option<&Value>, facts: &Map<String, Value>) -> Explanation {
    let explained = rules::explain_rule_group_with_absent_conditions(group, facts, true);
    Explanation {
        matched: explained.matched,
        failed: explained.failed,
    }
}

pub fn tests_field(group: Option<&Value>, field: &str) -> bool {
    rules::tests_field(group, field)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FactRules;

impl RuleEvaluator for FactRules {
    fn matches(&self, group: &Value, facts: &Map<String, Value>) -> bool {
        evaluate_rule_group(Some(group), facts)
    }
}
