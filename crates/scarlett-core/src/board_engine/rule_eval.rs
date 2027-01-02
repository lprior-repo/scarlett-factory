use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::board_engine::rules;

const MAX_RULE_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RuleGroup {
    pub operator: String,
    pub conditions: Vec<RuleMember>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum RuleMember {
    Group(RuleGroup),
    Leaf(Condition),
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Condition {
    pub field: String,
    pub operator: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FailedCondition {
    #[serde(flatten)]
    pub condition: Condition,
    pub actual: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Explanation {
    pub matched: bool,
    pub failed: Vec<FailedCondition>,
}

fn evaluate_condition(condition: &Condition, facts: &Map<String, Value>) -> bool {
    rules::evaluate_condition_parts(
        Some(&condition.field),
        Some(&condition.operator),
        condition.value.as_ref(),
        facts,
    )
}

pub fn explain_rule_group(group: Option<&RuleGroup>, facts: &Map<String, Value>) -> Explanation {
    explain_rule_group_at(group, facts, 0)
}

fn explain_rule_group_at(
    group: Option<&RuleGroup>,
    facts: &Map<String, Value>,
    depth: usize,
) -> Explanation {
    if depth > MAX_RULE_DEPTH {
        return Explanation {
            matched: false,
            failed: Vec::new(),
        };
    }
    let Some(group) = group else {
        return Explanation {
            matched: true,
            failed: Vec::new(),
        };
    };
    let results = group.conditions.iter().map(|member| match member {
        RuleMember::Group(nested) => {
            let explained = explain_rule_group_at(Some(nested), facts, depth + 1);
            (explained.matched, explained.failed)
        }
        RuleMember::Leaf(condition) => {
            let matched = evaluate_condition(condition, facts);
            let failed = if matched {
                Vec::new()
            } else {
                vec![FailedCondition {
                    condition: condition.clone(),
                    actual: rules::actual_of(facts, &condition.field).clone(),
                }]
            };
            (matched, failed)
        }
    });
    let (matched, failed) = rules::aggregate_rule_results(group.operator == "AND", results);
    Explanation { matched, failed }
}

pub fn evaluate_rule_group(group: Option<&RuleGroup>, facts: &Map<String, Value>) -> bool {
    explain_rule_group(group, facts).matched
}

fn tests_field_at(group: Option<&RuleGroup>, field: &str, depth: usize) -> bool {
    if depth > MAX_RULE_DEPTH {
        return false;
    }
    group.is_some_and(|group| {
        group.conditions.iter().any(|member| match member {
            RuleMember::Leaf(condition) => condition.field == field,
            RuleMember::Group(nested) => tests_field_at(Some(nested), field, depth + 1),
        })
    })
}

pub fn tests_field(group: Option<&RuleGroup>, field: &str) -> bool {
    tests_field_at(group, field, 0)
}
