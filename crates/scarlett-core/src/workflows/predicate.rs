use std::cmp::Ordering;

use serde_json::Value;

use super::Evaluation;
use crate::contracts::workflow_mapping_template::{MappingValue, traverse_mapping_path};
use crate::domain::js_text::js_truthy;

pub fn evaluate(context: Evaluation<'_>, predicate: &Value, input: &Value) -> Result<bool, String> {
    let op = predicate
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| "Predicate has no operator".to_owned())?;
    match op {
        "and" | "or" => {
            let args = predicate
                .get("args")
                .and_then(Value::as_array)
                .ok_or_else(|| "Predicate args must be an array".to_owned())?;
            let mut result = op == "and";
            let mut error = None;
            for arg in args {
                match evaluate(context, arg, input) {
                    Ok(current) => {
                        result = if op == "and" {
                            result && current
                        } else {
                            result || current
                        };
                    }
                    Err(message) => {
                        if error.is_none() {
                            error = Some(message);
                        }
                    }
                }
            }
            error.map_or(Ok(result), Err)
        }
        "not" => Ok(!evaluate(
            context,
            predicate.get("arg").unwrap_or(&Value::Null),
            input,
        )?),
        "exists" | "notExists" => {
            let path = predicate
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "Predicate path is missing".to_owned())?;
            let exists = path_value(context, path, input).is_some();
            Ok(if op == "exists" { exists } else { !exists })
        }
        "truthy" | "falsy" => {
            let value = operand(context, predicate.get("value"), input);
            let truth = value.is_truthy();
            Ok(if op == "truthy" { truth } else { !truth })
        }
        "in" | "notIn" => {
            let value = operand(context, predicate.get("value"), input);
            let found = predicate
                .get("set")
                .and_then(Value::as_array)
                .is_some_and(|set| set.iter().any(|item| value.equals(Operand::Borrowed(item))));
            Ok(if op == "in" { found } else { !found })
        }
        "eq" | "ne" | "lt" | "lte" | "gt" | "gte" => {
            let left = operand(context, predicate.get("left"), input);
            let right = operand(context, predicate.get("right"), input);
            let ordering = left.compare(right);
            Ok(match op {
                "eq" => left.equals(right),
                "ne" => !left.equals(right),
                "lt" => ordering == Some(Ordering::Less),
                "lte" => matches!(ordering, Some(Ordering::Less | Ordering::Equal)),
                "gt" => ordering == Some(Ordering::Greater),
                "gte" => matches!(ordering, Some(Ordering::Greater | Ordering::Equal)),
                _ => unreachable!(),
            })
        }
        _ => Err(format!("Unsupported predicate operator {op}")),
    }
}

#[derive(Clone, Copy)]
enum Operand<'predicate, 'context> {
    Missing,
    Borrowed(&'predicate Value),
    Context(&'context Value),
    Length(usize),
}

impl Operand<'_, '_> {
    fn is_truthy(self) -> bool {
        match self {
            Self::Borrowed(value) => js_truthy(value),
            Self::Context(value) => js_truthy(value),
            Self::Length(length) => length != 0,
            Self::Missing => false,
        }
    }

    fn equals(self, other: Self) -> bool {
        match (self, other) {
            (Self::Missing, Self::Missing) => true,
            (Self::Missing, Self::Borrowed(value)) => value.is_null(),
            (Self::Borrowed(value), Self::Missing) => value.is_null(),
            (Self::Missing, Self::Context(value)) => value.is_null(),
            (Self::Context(value), Self::Missing) => value.is_null(),
            (Self::Missing, Self::Length(_)) | (Self::Length(_), Self::Missing) => false,
            (Self::Borrowed(left), Self::Borrowed(right)) => left == right,
            (Self::Borrowed(left), Self::Context(right)) => left == right,
            (Self::Context(left), Self::Borrowed(right)) => left == right,
            (Self::Context(left), Self::Context(right)) => left == right,
            (Self::Length(left), Self::Length(right)) => left == right,
            (Self::Length(left), Self::Borrowed(right)) => right.as_u64() == Some(left as u64),
            (Self::Borrowed(right), Self::Length(left)) => right.as_u64() == Some(left as u64),
            (Self::Length(left), Self::Context(right)) => right.as_u64() == Some(left as u64),
            (Self::Context(right), Self::Length(left)) => right.as_u64() == Some(left as u64),
        }
    }

    fn compare(self, other: Self) -> Option<Ordering> {
        let number = |operand: Self| match operand {
            Self::Borrowed(value) => value.as_number().and_then(|value| value.as_f64()),
            Self::Context(value) => value.as_number().and_then(|value| value.as_f64()),
            Self::Length(length) => Some(length as f64),
            Self::Missing => None,
        };
        if let (Some(left), Some(right)) = (number(self), number(other)) {
            return left.partial_cmp(&right);
        }
        match (self, other) {
            (Self::Borrowed(Value::String(left)), Self::Borrowed(Value::String(right))) => {
                Some(left.cmp(right))
            }
            (Self::Borrowed(Value::String(left)), Self::Context(Value::String(right))) => {
                Some(left.cmp(right))
            }
            (Self::Context(Value::String(left)), Self::Borrowed(Value::String(right))) => {
                Some(left.cmp(right))
            }
            (Self::Context(Value::String(left)), Self::Context(Value::String(right))) => {
                Some(left.cmp(right))
            }
            _ => None,
        }
    }
}

fn operand<'predicate, 'context>(
    context: Evaluation<'context>,
    value: Option<&'predicate Value>,
    input: &'context Value,
) -> Operand<'predicate, 'context> {
    let Some(value) = value else {
        return Operand::Missing;
    };
    value.get("path").and_then(Value::as_str).map_or_else(
        || {
            value
                .get("literal")
                .map_or(Operand::Missing, Operand::Borrowed)
        },
        |path| {
            path_value(context, path, input).map_or(Operand::Missing, |value| match value {
                MappingValue::Borrowed(value) => Operand::Context(value),
                MappingValue::ArrayLength(length) => Operand::Length(length),
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::evaluate;
    use crate::workflows::Evaluation;

    fn context<'a>(
        init_data: &'a serde_json::Value,
        state: &'a serde_json::Value,
        request_context: &'a serde_json::Value,
        step_results: &'a BTreeMap<String, serde_json::Value>,
    ) -> Evaluation<'a> {
        Evaluation {
            init_data,
            state,
            request_context,
            step_results,
        }
    }

    #[test]
    fn membership_compares_set_values_without_ownership() {
        let init = json!({});
        let state = json!({});
        let request = json!({});
        let steps = BTreeMap::new();
        let input = json!({"status": "ready"});
        let predicate = json!({
            "op": "in",
            "value": {"path": "inputData.status"},
            "set": ["queued", "ready"]
        });
        assert!(evaluate(context(&init, &state, &request, &steps), &predicate, &input).unwrap());
    }

    #[test]
    fn malformed_combinator_validates_all_arguments() {
        let init = json!({});
        let state = json!({});
        let request = json!({});
        let steps = BTreeMap::new();
        let input = json!({});
        let predicate = json!({
            "op": "and",
            "args": [{"op": "missing"}, {"op": "alsoMissing"}]
        });
        let error = evaluate(context(&init, &state, &request, &steps), &predicate, &input)
            .expect_err("malformed combinator must fail");
        assert_eq!(error, "Unsupported predicate operator missing");
    }

    #[test]
    fn array_length_compares_with_context_and_negative_literal() {
        let init = json!({});
        let state = json!({"minimum": -1});
        let request = json!({});
        let steps = BTreeMap::new();
        let input = json!({"items": []});
        for right in [json!({"path": "state.minimum"}), json!({"literal": -1})] {
            let predicate = json!({
                "op": "gt",
                "left": {"path": "inputData.items.length"},
                "right": right,
            });
            assert!(
                evaluate(context(&init, &state, &request, &steps), &predicate, &input).unwrap()
            );
        }
    }
}

fn path_value<'a>(
    context: Evaluation<'a>,
    path: &str,
    input: &'a Value,
) -> Option<MappingValue<'a>> {
    let (namespace, rest) = path.split_once('.').map_or((path, ""), |pair| pair);
    match namespace {
        "initData" => traverse_mapping_path(Some(context.init_data), rest, "predicate").ok()?,
        "inputData" => traverse_mapping_path(Some(input), rest, "predicate").ok()?,
        "state" => traverse_mapping_path(Some(context.state), rest, "predicate").ok()?,
        "requestContext" => {
            traverse_mapping_path(Some(context.request_context), rest, "predicate").ok()?
        }
        "stepResults" => {
            let (id, rest) = rest.split_once('.').map_or((rest, ""), |pair| pair);
            traverse_mapping_path(context.step_results.get(id), rest, "predicate").ok()?
        }
        _ => return None,
    }
}
