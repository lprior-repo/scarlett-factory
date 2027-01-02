use dioxus::prelude::*;
use serde_json::Value;
use std::str::FromStr;

use crate::ui::form_text;

pub(super) const CONDITION_FIELDS: &[&str] = &[
    "item.labels",
    "item.title",
    "item.author",
    "item.key",
    "item.state",
    "item.assignees",
    "item.trusted",
    "pullRequest.trusted",
    "pullRequest.fromFactory",
    "source.kind",
    "source.integration",
    "source.provider",
    "source.repository",
    "item.pullRequest",
    "item.hasPullRequest",
    "item.hasIssue",
    "author.trusted",
    "card.phase",
    "event.type",
    "event.reason",
    "event.labels.added",
    "event.labels.removed",
    "event.assignees.added",
    "event.assignees.removed",
    "pullRequest.closesIssue",
    "closedIssue.phase",
    "closedIssue.hasPullRequest",
];
pub(super) const CONDITION_OPERATORS: &[&str] = &[
    "equals",
    "not_equals",
    "contains",
    "not_contains",
    "in",
    "not_in",
    "exists",
    "not_exists",
    "greater_than",
    "less_than",
    "greater_than_or_equal",
    "less_than_or_equal",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConditionDraft {
    pub(super) field: String,
    pub(super) operator: String,
    pub(super) value_type: &'static str,
    pub(super) value: String,
}

pub(super) fn empty_condition_draft() -> ConditionDraft {
    ConditionDraft {
        field: CONDITION_FIELDS[0].to_owned(),
        operator: CONDITION_OPERATORS[0].to_owned(),
        value_type: "string",
        value: String::new(),
    }
}

pub(super) fn condition_value(row: &ConditionDraft) -> Option<Value> {
    if matches!(row.operator.as_str(), "exists" | "not_exists") {
        return None;
    }
    let parse = |value: &str| -> Option<Value> {
        match row.value_type {
            "number" => serde_json::Number::from_str(value).ok().map(Value::Number),
            "boolean" => match value {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            "mixed" => serde_json::from_str(value).ok().filter(|value: &Value| {
                value.is_boolean() || value.is_number() || value.is_string()
            }),
            _ => Some(Value::String(value.to_owned())),
        }
    };
    if matches!(row.operator.as_str(), "in" | "not_in") {
        let values = if row.value.is_empty() {
            Vec::new()
        } else if row.value_type == "mixed" {
            row.value
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<Vec<Value>, _>>()
                .ok()?
        } else {
            row.value.lines().map(parse).collect::<Option<Vec<_>>>()?
        };
        Some(Value::Array(values))
    } else if numeric_operator(&row.operator) {
        serde_json::Number::from_str(&row.value)
            .ok()
            .map(Value::Number)
    } else {
        parse(&row.value)
    }
}

pub(super) fn conditions_match(
    rows: &[ConditionDraft],
    operator: &str,
    when: Option<&Value>,
) -> bool {
    let Some(when) = when else {
        return rows.is_empty();
    };
    when.get("operator").and_then(Value::as_str) == Some(operator)
        && when
            .get("conditions")
            .and_then(Value::as_array)
            .is_some_and(|saved| {
                saved.len() == rows.len()
                    && rows.iter().zip(saved).all(|(row, condition)| {
                        condition.get("field").and_then(Value::as_str) == Some(row.field.as_str())
                            && condition.get("operator").and_then(Value::as_str)
                                == Some(row.operator.as_str())
                            && if matches!(row.operator.as_str(), "exists" | "not_exists") {
                                condition.get("value").is_none()
                            } else {
                                condition.get("value") == condition_value(row).as_ref()
                            }
                    })
            })
}

pub(super) fn condition_drafts(when: Option<&Value>) -> Vec<ConditionDraft> {
    if !condition_group_editable(when) {
        return Vec::new();
    }
    when.and_then(|when| {
        let conditions = when.get("conditions")?.as_array()?;
        conditions
            .iter()
            .all(|condition| condition.get("field").and_then(Value::as_str).is_some())
            .then_some(conditions)
    })
    .map(|conditions| {
        conditions
            .iter()
            .map(|condition| {
                let value = condition.get("value");
                let operator = condition
                    .get("operator")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let value_type = match value {
                    Some(Value::Bool(_)) => "boolean",
                    Some(Value::Number(_)) => "number",
                    Some(Value::Array(values))
                        if values.first().is_some_and(Value::is_boolean)
                            && values.iter().all(Value::is_boolean) =>
                    {
                        "boolean"
                    }
                    Some(Value::Array(values))
                        if values.first().is_some_and(Value::is_number)
                            && values.iter().all(Value::is_number) =>
                    {
                        "number"
                    }
                    Some(Value::Array(values))
                        if values.iter().all(Value::is_string)
                            && values.iter().all(|item| {
                                item.as_str()
                                    .is_some_and(|text| !text.contains(['\n', '\r']))
                            }) =>
                    {
                        "string"
                    }
                    Some(Value::Array(_)) => "mixed",
                    _ => "string",
                };
                let value = if matches!(operator, "exists" | "not_exists") {
                    String::new()
                } else {
                    match value {
                        Some(Value::Array(values)) => {
                            let lines = values
                                .iter()
                                .map(|value| {
                                    if value_type == "mixed" {
                                        value.to_string()
                                    } else {
                                        match value {
                                            Value::String(text) => text.clone(),
                                            _ => value.to_string(),
                                        }
                                    }
                                })
                                .collect::<Vec<_>>();
                            if lines.is_empty() {
                                String::new()
                            } else {
                                lines.join("\n") + "\n"
                            }
                        }
                        Some(Value::String(text)) => text.clone(),
                        Some(value) => value.to_string(),
                        None => String::new(),
                    }
                };
                ConditionDraft {
                    field: condition
                        .get("field")
                        .and_then(Value::as_str)
                        .unwrap_or(CONDITION_FIELDS[0])
                        .to_owned(),
                    operator: condition
                        .get("operator")
                        .and_then(Value::as_str)
                        .filter(|operator| CONDITION_OPERATORS.contains(operator))
                        .unwrap_or(CONDITION_OPERATORS[0])
                        .to_owned(),
                    value_type,
                    value,
                }
            })
            .collect()
    })
    .unwrap_or_default()
}

fn numeric_operator(operator: &str) -> bool {
    matches!(
        operator,
        "greater_than" | "less_than" | "greater_than_or_equal" | "less_than_or_equal"
    )
}

fn condition_row_editable(condition: &Value) -> bool {
    let Some(condition) = condition.as_object() else {
        return false;
    };
    if condition
        .keys()
        .any(|key| !matches!(key.as_str(), "field" | "operator" | "value"))
    {
        return false;
    }
    if !condition
        .get("field")
        .and_then(Value::as_str)
        .is_some_and(|field| CONDITION_FIELDS.contains(&field))
    {
        return false;
    }
    let Some(operator) = condition
        .get("operator")
        .and_then(Value::as_str)
        .filter(|operator| CONDITION_OPERATORS.contains(operator))
    else {
        return false;
    };
    let value = condition.get("value");
    if matches!(operator, "exists" | "not_exists") {
        return value.is_none();
    }
    if matches!(operator, "in" | "not_in") {
        return value.is_some_and(|value| {
            value.as_array().is_some_and(|values| {
                values.len() <= 100
                    && values.iter().all(|item| {
                        item.is_boolean()
                            || item.is_number()
                            || item
                                .as_str()
                                .is_some_and(|text| text.chars().count() <= 500)
                    })
            })
        });
    }
    if numeric_operator(operator) {
        return value.is_some_and(|value| value.as_f64().is_some());
    }
    value.is_some_and(|item| {
        item.as_bool().is_some()
            || item.as_f64().is_some()
            || item
                .as_str()
                .is_some_and(|text| text.chars().count() <= 500)
    })
}

pub(super) fn condition_group_editable(when: Option<&Value>) -> bool {
    let Some(when) = when else { return true };
    let Some(object) = when.as_object() else {
        return false;
    };
    if object
        .keys()
        .any(|key| key != "operator" && key != "conditions")
        || !matches!(
            object.get("operator").and_then(Value::as_str),
            Some("AND" | "OR")
        )
    {
        return false;
    }
    let Some(conditions) = object.get("conditions").and_then(Value::as_array) else {
        return false;
    };
    !conditions.is_empty()
        && conditions.len() <= 20
        && conditions.iter().all(condition_row_editable)
}

pub(super) fn condition_patch(
    fields: &super::rule_editor::RuleFields,
    edited: bool,
) -> Option<&Value> {
    if fields.clear_when {
        Some(&Value::Null)
    } else if fields.replace_when && edited {
        fields.when.as_ref().or(Some(&Value::Null))
    } else {
        None
    }
}

pub(super) fn condition_group_operator(when: Option<&Value>) -> &'static str {
    match when
        .and_then(|when| when.get("operator"))
        .and_then(Value::as_str)
    {
        Some("OR") => "OR",
        _ => "AND",
    }
}

pub(super) fn read_when(event: &Event<FormData>) -> Result<Option<Value>, String> {
    if event.get_first("conditions-enabled").is_none()
        && event.get_first("replace-conditions").is_none()
    {
        return Ok(None);
    }
    let count = form_text(event, "condition-count")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    if count == 0 || count > 20 {
        return Err("Add between 1 and 20 conditions.".to_owned());
    }
    let mut conditions = Vec::with_capacity(count);
    for index in 0..count {
        let field = form_text(event, &format!("condition-{index}-field")).unwrap_or_default();
        let operator = form_text(event, &format!("condition-{index}-operator")).unwrap_or_default();
        if !CONDITION_FIELDS.contains(&field.as_str())
            || !CONDITION_OPERATORS.contains(&operator.as_str())
        {
            return Err("Choose a supported condition field and operator.".to_owned());
        }
        let mut condition = serde_json::Map::new();
        condition.insert("field".into(), field.into());
        condition.insert("operator".into(), operator.clone().into());
        if !matches!(operator.as_str(), "exists" | "not_exists") {
            let raw = form_text(event, &format!("condition-{index}-value")).unwrap_or_default();
            let value_type = form_text(event, &format!("condition-{index}-value-type"))
                .unwrap_or_else(|| "string".to_owned());
            let parse_value = |value: &str| -> Result<Value, String> {
                match value_type.as_str() {
                    "string" if value.chars().count() <= 500 => Ok(Value::String(value.to_owned())),
                    "string" => Err("Condition values must be 500 characters or fewer.".to_owned()),
                    "number" => serde_json::Number::from_str(value)
                        .ok()
                        .map(Value::Number)
                        .ok_or_else(|| "Enter a finite number for this condition.".to_owned()),
                    "boolean" => match value {
                        "true" => Ok(Value::Bool(true)),
                        "false" => Ok(Value::Bool(false)),
                        _ => Err("Choose true or false for this condition.".to_owned()),
                    },
                    "mixed" => {
                        let item: Value = serde_json::from_str(value).map_err(|_| {
                            "Enter each mixed list value as a JSON scalar.".to_owned()
                        })?;
                        if item.is_boolean()
                            || item.is_number()
                            || item
                                .as_str()
                                .is_some_and(|text| text.chars().count() <= 500)
                        {
                            Ok(item)
                        } else {
                            Err("Enter each mixed list value as a JSON scalar.".to_owned())
                        }
                    }
                    _ => Err("Choose a supported condition value type.".to_owned()),
                }
            };
            let value = if matches!(operator.as_str(), "in" | "not_in") {
                let values = if raw.is_empty() {
                    Vec::new()
                } else {
                    raw.lines().collect::<Vec<_>>()
                };
                if values.len() > 100 {
                    return Err("Condition lists may contain at most 100 values.".to_owned());
                }
                if value_type == "mixed" && values.iter().any(|line| line.trim().is_empty()) {
                    return Err("Enter each mixed list value as a JSON scalar.".to_owned());
                }
                Value::Array(
                    values
                        .into_iter()
                        .map(parse_value)
                        .collect::<Result<Vec<_>, _>>()?,
                )
            } else if numeric_operator(&operator) {
                serde_json::Number::from_str(&raw)
                    .ok()
                    .map(Value::Number)
                    .ok_or_else(|| "Enter a finite number for this condition.".to_owned())?
            } else {
                parse_value(&raw)?
            };
            condition.insert("value".into(), value);
        }
        conditions.push(Value::Object(condition));
    }
    let operator = form_text(event, "conditions-operator").unwrap_or_else(|| "AND".to_owned());
    if !matches!(operator.as_str(), "AND" | "OR") {
        return Err("Choose AND or OR for the condition group.".to_owned());
    }
    Ok(Some(
        serde_json::json!({"operator": operator, "conditions": conditions}),
    ))
}
