use crate::units::factory_scarlett_api_responses::compose::SCOPE_KEY;
use crate::units::parity::mastra::stored_scope::StoredScope;
use regex::Regex;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

const MAX_BLOCKS: usize = 128;
const MAX_RULE_DEPTH: usize = 3;
const MAX_RULE_MEMBERS: usize = 20;
const MAX_OUTPUT: usize = 131_072;
static VARIABLE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"\{\{\s*([a-zA-Z_][a-zA-Z0-9_.]*)\s*(?:\|\|\s*(?:'([^']*)'|"([^"]*)")\s*)?\}\}"#)
        .ok()
});

pub(super) async fn resolve(
    pool: &PgPool,
    scope: &StoredScope,
    resource: &str,
    blocks: &[Value],
    context: &Map<String, Value>,
) -> Result<String, ()> {
    if blocks.len() > MAX_BLOCKS || serde_json::to_vec(context).map_err(|_| ())?.len() > 16_384 {
        return Err(());
    }
    let mut ids = HashSet::new();
    let mut selected = 0u128;
    for (index, block) in blocks.iter().enumerate() {
        if block["type"] != "text" && !rules_match(block.get("rules"), context, 1)? {
            continue;
        }
        if block["type"] == "prompt_block_ref" {
            let id = block["id"].as_str().ok_or(())?;
            if id.len() > 256 {
                return Err(());
            }
            ids.insert(id);
        }
        selected |= 1u128 << index;
    }
    let mut drafts = HashMap::new();
    if !ids.is_empty() {
        let ids = ids.into_iter().collect::<Vec<_>>();
        let rows = sqlx::query_as::<_, (String, Option<String>, Option<Value>, bool)>(
            r#"
            SELECT p.id, CASE WHEN octet_length(v.content)<=65536 THEN v.content END,
                   CASE WHEN octet_length(v.rules::text)<=65536 THEN v.rules END,
                   COALESCE(octet_length(v.rules::text)>65536,false)
            FROM scarlett_prompt_blocks p JOIN LATERAL (
                SELECT content,rules FROM scarlett_prompt_block_versions WHERE "blockId"=p.id
                ORDER BY "versionNumber" DESC LIMIT 1
            ) v ON TRUE WHERE p.id=ANY($1) AND p.metadata -> $2::text = to_jsonb($3::text)
              AND p."organizationId"=$4 AND p."projectId"=$5"#,
        )
        .bind(ids)
        .bind(SCOPE_KEY)
        .bind(resource)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .fetch_all(pool)
        .await
        .map_err(|_| ())?;
        for (id, text, rules, oversize) in rows {
            if oversize {
                return Err(());
            }
            if rules_match(rules.as_ref(), context, 1)? {
                drafts.insert(id, text.ok_or(())?);
            }
        }
    }
    let mut output = String::new();
    for (index, block) in blocks.iter().enumerate() {
        if selected & (1u128 << index) == 0 {
            continue;
        }
        let template = if block["type"] == "prompt_block_ref" {
            let Some(text) = drafts.get(block["id"].as_str().ok_or(())?) else {
                continue;
            };
            text.as_str()
        } else {
            block["content"].as_str().ok_or(())?
        };
        let start = output.len();
        if start > 0 {
            push(&mut output, "\n\n")?;
        }
        render(&mut output, template, context)?;
        if output[start..].trim().is_empty() {
            output.truncate(start);
        }
    }
    Ok(output)
}

fn push(out: &mut String, text: &str) -> Result<(), ()> {
    if text.len() > MAX_OUTPUT.saturating_sub(out.len()) {
        return Err(());
    }
    out.push_str(text);
    Ok(())
}

fn render(out: &mut String, template: &str, context: &Map<String, Value>) -> Result<(), ()> {
    let mut offset = 0;
    for captures in VARIABLE.as_ref().ok_or(())?.captures_iter(template) {
        let full = captures.get(0).ok_or(())?;
        push(out, &template[offset..full.start()])?;
        match resolve_path(context, &captures[1]).as_deref() {
            Some(Value::String(value)) => push(out, value)?,
            None | Some(Value::Null) => push(
                out,
                captures
                    .get(2)
                    .or_else(|| captures.get(3))
                    .unwrap_or(full)
                    .as_str(),
            )?,
            Some(other) => push(out, &other.to_string())?,
        }
        offset = full.end();
    }
    push(out, &template[offset..])
}

fn rules_match(
    rule: Option<&Value>,
    context: &Map<String, Value>,
    depth: usize,
) -> Result<bool, ()> {
    let Some(rule) = rule.filter(|rule| !rule.is_null()) else {
        return Ok(true);
    };
    let Some(conditions) = rule.get("conditions").and_then(Value::as_array) else {
        return Err(());
    };
    if depth > MAX_RULE_DEPTH || conditions.len() > MAX_RULE_MEMBERS {
        return Err(());
    }
    if conditions.is_empty() {
        return Ok(true);
    }
    let and = match rule.get("operator").and_then(Value::as_str) {
        Some("AND") => true,
        Some("OR") => false,
        _ => return Err(()),
    };
    let mut matched = and;
    for condition in conditions {
        let member = if condition.get("conditions").is_some() {
            rules_match(Some(condition), context, depth + 1)?
        } else {
            rule_matches(condition, context)?
        };
        matched = if and {
            matched && member
        } else {
            matched || member
        };
    }
    Ok(matched)
}

fn rule_matches(rule: &Value, context: &Map<String, Value>) -> Result<bool, ()> {
    let field = rule.get("field").and_then(Value::as_str).ok_or(())?;
    let operator = rule.get("operator").and_then(Value::as_str).ok_or(())?;
    let resolved = resolve_path(context, field);
    let actual = resolved.as_deref();
    let expected = rule.get("value");
    Ok(match operator {
        "equals" => match (actual, expected) {
            (None, None) => true,
            (Some(a), Some(b)) => js_equal(a, b),
            _ => false,
        },
        "not_equals" => match (actual, expected) {
            (Some(left), Some(right)) => !js_equal(left, right),
            (None, None) => false,
            _ => true,
        },
        "contains" => actual
            .zip(expected)
            .is_some_and(|(left, right)| contains(left, right)),
        "not_contains" => actual
            .zip(expected)
            .is_none_or(|(left, right)| !contains(left, right)),
        "greater_than" => numeric_compare(actual, expected, |a, b| a > b),
        "less_than" => numeric_compare(actual, expected, |a, b| a < b),
        "greater_than_or_equal" => numeric_compare(actual, expected, |a, b| a >= b),
        "less_than_or_equal" => numeric_compare(actual, expected, |a, b| a <= b),
        "in" => expected.and_then(Value::as_array).is_some_and(|items| {
            actual.is_some_and(|value| items.iter().any(|item| js_equal(value, item)))
        }),
        "not_in" => expected.and_then(Value::as_array).is_some_and(|items| {
            actual.is_none_or(|value| !items.iter().any(|item| js_equal(value, item)))
        }),
        "exists" => actual.is_some_and(|value| !value.is_null()),
        "not_exists" => actual.is_none_or(Value::is_null),
        _ => return Err(()),
    })
}

fn js_equal(left: &Value, right: &Value) -> bool {
    if let (Some(a), Some(b)) = (left.as_f64(), right.as_f64()) {
        return a == b;
    }
    !left.is_object()
        && !left.is_array()
        && !right.is_object()
        && !right.is_array()
        && left == right
}

fn contains(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::String(text), Value::String(part)) => text.contains(part),
        (Value::Array(items), value) => items.iter().any(|item| js_equal(item, value)),
        _ => false,
    }
}

fn numeric_compare(
    actual: Option<&Value>,
    expected: Option<&Value>,
    compare: impl Fn(f64, f64) -> bool,
) -> bool {
    actual
        .and_then(Value::as_f64)
        .zip(expected.and_then(Value::as_f64))
        .is_some_and(|(a, b)| compare(a, b))
}

fn resolve_path<'a>(context: &'a Map<String, Value>, path: &str) -> Option<Cow<'a, Value>> {
    let mut parts = path.split('.');
    let mut value = context.get(parts.next()?)?;
    while let Some(part) = parts.next() {
        value = match value {
            Value::Array(items) if part == "length" => {
                return parts
                    .next()
                    .is_none()
                    .then(|| Cow::Owned(Value::from(items.len())));
            }
            Value::Array(items) => {
                if part.starts_with('+') || (part.len() > 1 && part.starts_with('0')) {
                    return None;
                }
                items.get(part.parse::<usize>().ok()?)?
            }
            _ => value.get(part)?,
        };
    }
    Some(Cow::Borrowed(value))
}
