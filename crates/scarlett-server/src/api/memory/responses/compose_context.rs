use std::{borrow::Cow, cell::Cell};

use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use serde_json::{Map, Value};

use super::Error;

const MAX_CONTEXT_BYTES: usize = 16_384;
const MAX_CONTEXT_VALUES: usize = 256;
const MAX_CONTEXT_DEPTH: usize = 8;
const MAX_RULE_DEPTH: usize = 3;
const MAX_RULE_MEMBERS: usize = 20;
const MAX_RULE_LIST: usize = 100;
const MAX_RULE_WORK: usize = 2 * 1024 * 1024;

pub(super) struct Context<'a> {
    body: Option<&'a Map<String, Value>>,
    query: Option<Map<String, Value>>,
    rule_work: Cell<usize>,
}

impl<'a> Context<'a> {
    pub(super) fn new(body: Option<&'a Value>, query: Option<&str>) -> Result<Self, Error> {
        let query = query.map(decode_query).transpose()?.flatten();
        let body = body
            .map(|body| body.as_object().ok_or(Error::InvalidContext))
            .transpose()?;
        let mut budget = Budget {
            bytes: MAX_CONTEXT_BYTES,
            values: MAX_CONTEXT_VALUES,
        };
        for map in body.into_iter().chain(query.as_ref()) {
            for (key, value) in map {
                budget.consume(key.len(), 0)?;
                budget.visit(value, 1)?;
            }
        }
        Ok(Self {
            body,
            query,
            rule_work: Cell::new(MAX_RULE_WORK),
        })
    }

    pub(super) fn effective(self, body: Option<&'a Value>) -> Cow<'a, Value> {
        match (body, self.query) {
            (Some(body), None) => Cow::Borrowed(body),
            (None, Some(query)) => Cow::Owned(Value::Object(query)),
            (None, None) => Cow::Owned(Value::Object(Map::new())),
            (Some(_), Some(mut query)) => {
                for (key, value) in self.body.into_iter().flatten() {
                    if !query.contains_key(key) {
                        query.insert(key.clone(), value.clone());
                    }
                }
                Cow::Owned(Value::Object(query))
            }
        }
    }

    fn fact(&self, key: &str) -> Option<&Value> {
        if key.starts_with("scarlett__") || matches!(key, "organizationId" | "user" | "__proto__") {
            return None;
        }
        self.query
            .as_ref()
            .and_then(|map| map.get(key))
            .or_else(|| self.body?.get(key))
    }

    fn charge(&self, work: usize) -> Result<(), Error> {
        self.rule_work
            .set(self.rule_work.get().checked_sub(work).ok_or(Error::Limit)?);
        Ok(())
    }

    pub(super) fn template(&self, path: &str) -> Option<&Value> {
        self.fact(path).or_else(|| {
            let mut parts = path.split('.');
            let root = self.fact(parts.next()?)?;
            parts.try_fold(root, |value, field| value.get(field))
        })
    }
}

fn decode_query(query: &str) -> Result<Option<Map<String, Value>>, Error> {
    let param = query.split('&').find_map(|param| {
        let (key, value) = param.split_once('=')?;
        (key.len() <= "requestContext".len() * 3
            && url::form_urlencoded::parse(key.as_bytes()).next()?.0 == "requestContext")
            .then_some((param, value))
    });
    let Some((param, encoded)) = param else {
        return Ok(None);
    };
    if encoded.len() > MAX_CONTEXT_BYTES * 3 {
        return Err(Error::Limit);
    }
    let Some((_, value)) = url::form_urlencoded::parse(param.as_bytes()).next() else {
        return Ok(None);
    };
    if value.len() > MAX_CONTEXT_BYTES {
        return Err(Error::Limit);
    }
    let decoded: Option<Value> = serde_json::from_str(&value).ok().or_else(|| {
        let config =
            GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
        let bytes = GeneralPurpose::new(&alphabet::STANDARD, config)
            .decode(value.as_bytes())
            .or_else(|_| GeneralPurpose::new(&alphabet::URL_SAFE, config).decode(value.as_bytes()))
            .ok()?;
        serde_json::from_slice(&bytes).ok()
    });
    Ok(match decoded {
        Some(Value::Object(map)) => Some(map),
        _ => None,
    })
}

struct Budget {
    bytes: usize,
    values: usize,
}

impl Budget {
    fn consume(&mut self, bytes: usize, values: usize) -> Result<(), Error> {
        self.bytes = self.bytes.checked_sub(bytes).ok_or(Error::Limit)?;
        self.values = self.values.checked_sub(values).ok_or(Error::Limit)?;
        Ok(())
    }

    fn visit(&mut self, value: &Value, depth: usize) -> Result<(), Error> {
        if depth > MAX_CONTEXT_DEPTH {
            return Err(Error::Limit);
        }
        self.consume(value.as_str().map_or(0, str::len), 1)?;
        match value {
            Value::Object(map) => {
                for (key, value) in map {
                    self.consume(key.len(), 0)?;
                    self.visit(value, depth + 1)?;
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.visit(item, depth + 1)?;
                }
            }
            _ => (),
        }
        Ok(())
    }
}

pub(super) fn rules_match(rule: Option<&Value>, context: &Context<'_>) -> Result<bool, Error> {
    match rule {
        None | Some(Value::Null) => Ok(true),
        Some(group) => evaluate(group, context, 1),
    }
}

fn evaluate(group: &Value, context: &Context<'_>, depth: usize) -> Result<bool, Error> {
    let Some(conditions) = group.get("conditions").and_then(Value::as_array) else {
        return Err(Error::InvalidRules);
    };
    if depth > MAX_RULE_DEPTH || conditions.len() > MAX_RULE_MEMBERS {
        return Err(Error::Limit);
    }
    let and = match group["operator"].as_str() {
        Some("AND") => true,
        Some("OR") => false,
        _ => return Err(Error::InvalidRules),
    };
    let mut matched = and;
    for condition in conditions {
        let member = if condition.get("conditions").is_some() {
            evaluate(condition, context, depth + 1)?
        } else {
            evaluate_condition(condition, context)?
        };
        matched = if and {
            matched && member
        } else {
            matched || member
        };
    }
    Ok(matched)
}

fn evaluate_condition(condition: &Value, context: &Context<'_>) -> Result<bool, Error> {
    let field = condition["field"].as_str().ok_or(Error::InvalidRules)?;
    let field = if field == "author.trusted" {
        "item.trusted"
    } else {
        field
    };
    let actual = context
        .fact(field)
        .filter(|value| !value.is_null() && !value.as_array().is_some_and(Vec::is_empty));
    let expected = condition.get("value");
    if expected
        .and_then(Value::as_array)
        .is_some_and(|items| items.len() > MAX_RULE_LIST)
    {
        return Err(Error::Limit);
    }
    let pair = actual.zip(expected);
    let operator = condition["operator"].as_str();
    if let Some((left, right)) = pair
        && matches!(
            operator,
            Some("equals" | "not_equals" | "contains" | "not_contains" | "in" | "not_in")
        )
    {
        let (left_count, left_size) = comparison_size(left);
        let (right_count, right_size) = comparison_size(right);
        let work = left_count
            .checked_mul(right_size)
            .zip(right_count.checked_mul(left_size))
            .and_then(|(left, right)| left.checked_add(right))
            .ok_or(Error::Limit)?;
        context.charge(work.max(1))?;
    } else {
        context.charge(1)?;
    }
    Ok(match operator {
        Some("exists") => actual.is_some(),
        Some("not_exists") => actual.is_none(),
        Some("equals") => pair.is_some_and(|(left, right)| matches(left, right)),
        Some("not_equals") => pair.is_none_or(|(left, right)| !matches(left, right)),
        Some("contains") => pair.is_some_and(|(left, right)| contains(left, right)),
        Some("not_contains") => pair.is_none_or(|(left, right)| !contains(left, right)),
        Some("in") => pair.is_some_and(in_list),
        Some("not_in") => !pair.is_some_and(in_list),
        Some("greater_than") => compare(pair, |left, right| left > right),
        Some("less_than") => compare(pair, |left, right| left < right),
        Some("greater_than_or_equal") => compare(pair, |left, right| left >= right),
        Some("less_than_or_equal") => compare(pair, |left, right| left <= right),
        _ => return Err(Error::InvalidRules),
    })
}

fn comparison_size(value: &Value) -> (usize, usize) {
    let size = |value: &Value| value.as_str().map_or(1, |text| text.len() + 1);
    match value {
        Value::Array(items) => (items.len(), items.iter().map(size).sum()),
        _ => (1, size(value)),
    }
}

pub(super) fn js_trim(text: &str) -> &str {
    text.trim_matches(|ch: char| (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}')
}

fn lower(text: &str) -> Cow<'_, str> {
    if text
        .bytes()
        .all(|byte| byte.is_ascii() && !byte.is_ascii_uppercase())
    {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.to_lowercase())
    }
}

fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::String(left), Value::String(right)) => {
            lower(js_trim(left)) == lower(js_trim(right))
        }
        (Value::Number(left), Value::Number(right)) => left.as_f64() == right.as_f64(),
        (Value::Array(_) | Value::Object(_), _) => false,
        _ => left == right,
    }
}

fn matches(left: &Value, right: &Value) -> bool {
    match left {
        Value::Array(items) => items.iter().any(|item| same(item, right)),
        _ => same(left, right),
    }
}

fn contains(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::String(left), Value::String(right)) => lower(left).contains(lower(right).as_ref()),
        (Value::Array(items), right) => items.iter().any(|item| same(item, right)),
        _ => false,
    }
}

fn in_list((left, right): (&Value, &Value)) -> bool {
    right
        .as_array()
        .is_some_and(|items| items.iter().any(|item| matches(left, item)))
}

fn compare(pair: Option<(&Value, &Value)>, test: impl Fn(f64, f64) -> bool) -> bool {
    pair.and_then(|(left, right)| left.as_f64().zip(right.as_f64()))
        .is_some_and(|(left, right)| test(left, right))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rule_facts_follow_pinned_operator_semantics() -> Result<(), Error> {
        let facts = json!({
            "none":null,"empty":[],"list":["  İ  ",5,false],"text":"A CAFÉ!",
            "number":5,"numericText":"5","item.trusted":false,
            "nested":{"town":"Montréal"},"nested.town":"flat value"
        });
        let context = Context::new(Some(&facts), None)?;
        for (field, operator, value, expected) in [
            ("empty", "exists", Value::Null, false),
            ("none", "not_exists", Value::Null, true),
            ("missing", "not_equals", json!(false), true),
            ("missing", "not_contains", json!("a"), true),
            ("empty", "not_in", json!(["a"]), true),
            ("empty", "in", json!(["a"]), false),
            ("list", "equals", json!("i\u{307}"), true),
            ("list", "contains", json!(5.0), true),
            ("text", "contains", json!("café"), true),
            ("text", "contains", json!(" café "), false),
            ("list", "in", json!([false]), true),
            ("list", "in", json!([["  İ  ", 5, false]]), false),
            ("number", "greater_than", json!(4), true),
            ("number", "less_than", json!(5), false),
            ("number", "greater_than_or_equal", json!(5.0), true),
            ("number", "less_than_or_equal", json!(5), true),
            ("numericText", "greater_than", json!(4), false),
            ("author.trusted", "equals", json!(false), true),
            ("nested.town", "equals", json!("flat value"), true),
        ] {
            let condition = json!({"field":field,"operator":operator,"value":value});
            assert_eq!(
                evaluate_condition(&condition, &context)?,
                expected,
                "{condition}"
            );
        }
        Ok(())
    }
}
