use serde_json::Value;
use sqlx::{PgPool, Row};

const SCOPE_KEY: &str = "mastra.resourceId";

#[derive(Debug)]
pub(super) enum Error {
    Storage(sqlx::Error),
    Missing(String),
    Unpublished(String),
}

struct PublishedBlock {
    content: String,
    rules: Option<Value>,
}

pub(super) async fn resolve(pool: &PgPool, instructions: &Value, scope: &str) -> Result<Value, Error> {
    let parsed;
    let instructions = match instructions {
        Value::String(serialized) => {
            parsed = serde_json::from_str::<Value>(serialized).ok();
            parsed.as_ref().filter(|value| value.is_array()).unwrap_or(instructions)
        }
        _ => instructions,
    };
    let Some(blocks) = instructions.as_array() else {
        return Ok(instructions.clone());
    };
    let context = Value::Object(Default::default());
    let mut rendered = Vec::with_capacity(blocks.len());
    for block in blocks {
        let Some(kind) = block.get("type").and_then(Value::as_str) else { continue };
        let content = match kind {
            "text" => block.get("content").and_then(Value::as_str).map(str::to_owned),
            "prompt_block" if block.get("rules").is_none_or(|rules| evaluate(rules, &context)) => block.get("content").and_then(Value::as_str).map(|text| render(text, &context)),
            "prompt_block" => None,
            "prompt_block_ref" => resolve_reference(pool, block, scope, &context).await?,
            _ => None,
        };
        if let Some(content) = content.filter(|content| !content.is_empty()) {
            rendered.push(content);
        }
    }
    Ok(Value::String(rendered.join("\n\n")))
}

async fn resolve_reference(
    pool: &PgPool,
    reference: &Value,
    scope: &str,
    context: &Value,
) -> Result<Option<String>, Error> {
    let id = reference.get("id").and_then(Value::as_str).unwrap_or_default().trim();
    if id.is_empty() {
        return Err(Error::Missing(String::new()));
    }
    let block = load_published(pool, id, scope).await?;
    if reference.get("rules").is_some_and(|rules| !evaluate(rules, context))
        || block.rules.as_ref().is_some_and(|rules| !evaluate(rules, context))
    {
        return Ok(None);
    }
    Ok(Some(render(&block.content, context)))
}

async fn load_published(pool: &PgPool, id: &str, scope: &str) -> Result<PublishedBlock, Error> {
    let parent = sqlx::query(
        "SELECT status,\"activeVersionId\" FROM mastra_prompt_blocks WHERE id=$1 AND metadata->>$2=$3",
    )
    .bind(id)
    .bind(SCOPE_KEY)
    .bind(scope)
    .fetch_optional(pool)
    .await
    .map_err(Error::Storage)?;
    let Some(parent) = parent else { return Err(Error::Missing(id.to_owned())) };
    let active_version: Option<String> = parent.try_get("activeVersionId").map_err(Error::Storage)?;
    if parent.try_get::<String, _>("status").map_err(Error::Storage)? != "published" {
        return Err(Error::Unpublished(id.to_owned()));
    }
    let Some(active_version) = active_version else { return Err(Error::Unpublished(id.to_owned())) };
    let version = sqlx::query(
        "SELECT content,rules FROM mastra_prompt_block_versions WHERE id=$1 AND \"blockId\"=$2",
    )
    .bind(active_version)
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(Error::Storage)?;
    let Some(version) = version else { return Err(Error::Unpublished(id.to_owned())) };
    Ok(PublishedBlock {
        content: version.try_get("content").map_err(Error::Storage)?,
        rules: version.try_get("rules").map_err(Error::Storage)?,
    })
}

fn render(template: &str, context: &Value) -> String {
    let mut rendered = String::with_capacity(template.len());
    let mut remaining = template;
    while let Some(start) = remaining.find("{{") {
        let Some(relative_end) = remaining[start + 2..].find("}}") else {
            rendered.push_str(remaining);
            return rendered;
        };
        let end = start + 2 + relative_end;
        rendered.push_str(&remaining[..start]);
        let key = remaining[start + 2..end].trim();
        if let Some(value) = lookup(context, key) {
            rendered.push_str(&scalar_text(value));
        }
        remaining = &remaining[end + 2..];
    }
    rendered.push_str(remaining);
    rendered
}

fn lookup<'a>(context: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(context, |value, field| value.get(field))
}

fn scalar_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        Value::Object(_) | Value::Array(_) => serde_json::to_string(value).unwrap_or_default(),
        _ => value.to_string(),
    }
}

fn evaluate(group: &Value, context: &Value) -> bool {
    let Some(conditions) = group.get("conditions").and_then(Value::as_array) else { return true };
    let any = group.get("operator").and_then(Value::as_str) == Some("OR");
    if any {
        conditions.iter().any(|condition| evaluate_member(condition, context))
    } else {
        conditions.iter().all(|condition| evaluate_member(condition, context))
    }
}

fn evaluate_member(condition: &Value, context: &Value) -> bool {
    if condition.get("conditions").is_some() { return evaluate(condition, context) }
    let actual = condition.get("field").and_then(Value::as_str).and_then(|field| lookup(context, field));
    let expected = condition.get("value");
    match condition.get("operator").and_then(Value::as_str) {
        Some("exists") => actual.is_some_and(|value| !value.is_null()),
        Some("not_exists") => actual.is_none_or(Value::is_null),
        Some("equals") => actual.zip(expected).is_some_and(|(left, right)| matches(left, right)),
        Some("not_equals") => actual.zip(expected).is_none_or(|(left, right)| !matches(left, right)),
        Some("contains") => actual.zip(expected).is_some_and(|(left, right)| contains(left, right)),
        Some("not_contains") => actual.zip(expected).is_none_or(|(left, right)| !contains(left, right)),
        Some("in") => actual.zip(expected).is_some_and(|(left, right)| right.as_array().is_some_and(|items| items.iter().any(|item| matches(left, item)))),
        Some("not_in") => actual.zip(expected).is_none_or(|(left, right)| right.as_array().is_none_or(|items| items.iter().all(|item| !matches(left, item)))),
        Some("greater_than") => compare(actual, expected, |left, right| left > right),
        Some("less_than") => compare(actual, expected, |left, right| left < right),
        Some("greater_than_or_equal") => compare(actual, expected, |left, right| left >= right),
        Some("less_than_or_equal") => compare(actual, expected, |left, right| left <= right),
        _ => false,
    }
}

fn matches(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::String(left), Value::String(right)) => left.trim().eq_ignore_ascii_case(right.trim()),
        (Value::Array(items), right) => items.iter().any(|item| matches(item, right)),
        _ => left == right,
    }
}

fn contains(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::String(left), Value::String(right)) => left.to_lowercase().contains(&right.to_lowercase()),
        (Value::Array(items), right) => items.iter().any(|item| matches(item, right)),
        _ => false,
    }
}

fn compare(left: Option<&Value>, right: Option<&Value>, test: impl Fn(f64, f64) -> bool) -> bool {
    left.and_then(Value::as_f64).zip(right.and_then(Value::as_f64)).is_some_and(|(left, right)| test(left, right))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn template_blocks_render_but_text_blocks_remain_literal_in_order() {
        let context = json!({"name":"Ada"});
        let text = "Literal {{name}}";
        let template = "Hello {{name}}";
        let inline_non_template = "Static inline";
        let joined = [text.to_owned(), render(template, &context), render(inline_non_template, &context), "Last".to_owned()].join("\n\n");
        assert_eq!(joined, "Literal {{name}}\n\nHello Ada\n\nStatic inline\n\nLast");
    }

    #[test]
    fn missing_context_is_empty_and_rules_skip_block() {
        let context = Value::Object(Default::default());
        assert_eq!(render("Hello {{name}}", &context), "Hello ");
        assert!(!evaluate(&serde_json::json!({"operator":"AND","conditions":[{"field":"name","operator":"exists"}]}), &context));
    }
}
