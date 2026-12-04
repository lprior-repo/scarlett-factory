//! Request parsing shared by Factory work-item creation and edits.

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::factory_http_snapshot::write_js_object;
use super::factory_js_text::is_whitespace;
use super::factory_projects::is_uuid;

/// Stable field order from `updateWorkItemBodySchema` in `routes/contracts.js`.
pub(super) const FIELDS: [&str; 7] = [
    "title",
    "description",
    "board",
    "parentWorkItemId",
    "stages",
    "sessions",
    "metadata",
];

/// Validates the shipped patch fields, strips unknown properties, and emits normalized values.
pub(super) fn parse(body: &Value) -> Option<Map<String, Value>> {
    let output = parse_fields(body, false)?;
    (!output.is_empty()).then_some(output)
}

/// Validates a create body, including the external-source input omitted by PATCH.
pub(super) fn parse_create(body: &Value) -> Option<Map<String, Value>> {
    parse_fields(body, true)
}

fn parse_fields(body: &Value, create: bool) -> Option<Map<String, Value>> {
    let input = body.as_object()?;
    let mut output = Map::new();

    if let Some(value) = input.get("title") {
        output.insert("title".into(), Value::String(parse_title(value)?));
    } else if create {
        return None;
    }
    if let Some(value) = input.get("description") {
        output.insert("description".into(), parse_description(value)?);
    }
    if let Some(value) = input.get("board") {
        output.insert(
            "board".into(),
            Value::String(parse_board(value)?.to_owned()),
        );
    }
    if create && let Some(value) = input.get("externalSource") {
        output.insert("externalSource".into(), parse_external_source(value)?);
    }
    if let Some(value) = input.get("parentWorkItemId") {
        output.insert("parentWorkItemId".into(), parse_parent_work_item_id(value)?);
    }
    if let Some(value) = input.get("stages") {
        output.insert("stages".into(), parse_stages(value)?);
    }
    if let Some(value) = input.get("sessions") {
        output.insert("sessions".into(), parse_sessions(value)?);
    }
    if let Some(value) = input.get("metadata") {
        output.insert("metadata".into(), parse_metadata(value)?);
    }

    Some(output)
}

fn parse_external_source(value: &Value) -> Option<Value> {
    if value.is_null() {
        return Some(Value::Null);
    }
    let source = value.as_object()?;
    let mut input = Map::new();
    for (key, max) in [("integrationId", 128), ("type", 128), ("externalId", 512)] {
        let text = source.get(key)?.as_str()?;
        if text.is_empty() || !within_code_points(text, max) {
            return None;
        }
        input.insert(key.into(), Value::String(text.to_owned()));
    }
    if let Some(url) = source.get("url") {
        let url = url.as_str()?;
        if !within_code_points(url, 2048) {
            return None;
        }
        input.insert("url".into(), Value::String(url.to_owned()));
    }
    Some(Value::Object(input))
}

fn parse_title(value: &Value) -> Option<String> {
    let title = bounded_raw_trimmed_text(value, 500)?;
    (!title.is_empty()).then(|| title.to_owned())
}

fn parse_description(value: &Value) -> Option<Value> {
    if value.is_null() {
        return Some(Value::Null);
    }
    let description = bounded_raw_trimmed_text(value, 8_000)?;
    Some(if description.is_empty() {
        Value::Null
    } else {
        Value::String(description.to_owned())
    })
}

fn parse_board(value: &Value) -> Option<&str> {
    let board = value.as_str()?;
    (!board.is_empty() && within_code_points(board, 128)).then_some(board)
}

fn parse_parent_work_item_id(value: &Value) -> Option<Value> {
    if value.is_null() {
        return Some(Value::Null);
    }
    let id = value.as_str()?;
    is_uuid(id).then(|| Value::String(id.to_owned()))
}

fn parse_stages(value: &Value) -> Option<Value> {
    let stages = value.as_array()?;
    if stages.is_empty() || stages.len() > 16 {
        return None;
    }
    let parsed = stages.iter().map(parse_stage).collect::<Option<Vec<_>>>()?;
    let unique_count = parsed
        .iter()
        .filter_map(Value::as_str)
        .collect::<HashSet<_>>()
        .len();
    (unique_count == parsed.len()).then_some(Value::Array(parsed))
}

fn parse_stage(value: &Value) -> Option<Value> {
    let stage = value.as_str()?;
    let (&first, rest) = stage.as_bytes().split_first()?;
    (stage.len() <= 64
        && first.is_ascii_alphanumeric()
        && rest
            .iter()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-')))
    .then(|| Value::String(stage.to_owned()))
}

fn parse_sessions(value: &Value) -> Option<Value> {
    let sessions = value.as_object()?;
    sessions
        .iter()
        .map(|(key, value)| {
            if key.is_empty() || !within_code_points(key, 64) {
                return None;
            }
            let session = value.as_object()?;
            let session_id = session_field(session, "sessionId")?;
            let branch = session_field(session, "branch")?;
            let thread_id = session_field(session, "threadId")?;
            Some((
                key.clone(),
                Value::Object(Map::from_iter([
                    ("sessionId".into(), Value::String(session_id.to_owned())),
                    ("branch".into(), Value::String(branch.to_owned())),
                    ("threadId".into(), Value::String(thread_id.to_owned())),
                ])),
            ))
        })
        .collect::<Option<Map<_, _>>>()
        .map(Value::Object)
}

fn parse_metadata(value: &Value) -> Option<Value> {
    if value.is_null() {
        return Some(Value::Null);
    }
    let metadata = value.as_object()?;
    let mut serialized = String::new();
    write_js_object(metadata, &mut serialized);
    if serialized.encode_utf16().take(16_385).count() > 16_384 {
        return None;
    }
    // JSON.parse on the original receives JavaScript numbers, not precise 64-bit integers.
    let mut metadata: Map<String, Value> = serde_json::from_str(&serialized).ok()?;
    metadata.retain(|key, _| !is_withheld_metadata_key(key));
    Some(Value::Object(metadata))
}

fn session_field<'a>(object: &'a Map<String, Value>, field: &str) -> Option<&'a str> {
    let value = object.get(field)?.as_str()?;
    (!value.is_empty() && within_code_points(value, 512)).then_some(value)
}
fn bounded_raw_trimmed_text(value: &Value, max: usize) -> Option<&str> {
    let text = value.as_str()?;
    within_code_points(text, max).then(|| text.trim_matches(is_whitespace))
}

fn is_withheld_metadata_key(key: &str) -> bool {
    matches!(
        key,
        "factoryRuleMaterializationKey"
            | "factoryPullRequestReconciliation"
            | "externalSourceMissingAt"
    )
}

fn within_code_points(value: &str, max: usize) -> bool {
    value.len() <= max || value.chars().take(max + 1).count() <= max
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{parse, parse_create};

    #[test]
    fn parses_normalized_fields_and_drops_unknown_and_nested_unknown_properties()
    -> Result<(), &'static str> {
        let parsed = parse(&json!({
            "title": "  Fix the board  ",
            "description": "  details\n ",
            "board": "review",
            "parentWorkItemId": "01234567-89ab-CDEF-0123-456789abcdef",
            "stages": ["todo", "doing"],
            "sessions": {"one": {"sessionId": "s", "branch": "b", "threadId": "t", "extra": true}},
            "metadata": {
                "keep": true,
                "factoryRuleMaterializationKey": "private",
                "externalSourceMissingAt": "private"
            },
            "unknown": "discard"
        }))
        .ok_or("valid patch was rejected")?;
        assert_eq!(parsed.get("title"), Some(&json!("Fix the board")));
        assert_eq!(parsed.get("description"), Some(&json!("details")));
        assert_eq!(parsed.get("board"), Some(&json!("review")));
        assert_eq!(
            parsed.get("parentWorkItemId"),
            Some(&json!("01234567-89ab-CDEF-0123-456789abcdef"))
        );
        assert_eq!(parsed.get("stages"), Some(&json!(["todo", "doing"])));
        assert_eq!(
            parsed.get("sessions"),
            Some(&json!({"one": {"sessionId": "s", "branch": "b", "threadId": "t"}}))
        );
        assert_eq!(parsed.get("metadata"), Some(&json!({"keep": true})));
        assert!(!parsed.contains_key("unknown"));
        Ok(())
    }

    #[test]
    fn rejects_empty_patch_and_invalid_values_at_each_schema_boundary() {
        assert!(parse(&json!({"unknown": true})).is_none());
        assert!(parse(&json!({"title": "  "})).is_none());
        assert!(parse(&json!({"title": "x".repeat(501)})).is_none());
        assert!(parse(&json!({"description": "x".repeat(8001)})).is_none());
        assert!(parse(&json!({"board": ""})).is_none());
        assert!(parse(&json!({"parentWorkItemId": "not-a-uuid"})).is_none());
        assert!(parse(&json!({"stages": ["todo", "todo"]})).is_none());
        assert!(parse(&json!({"stages": ["_todo"]})).is_none());
        assert!(
            parse(&json!({"sessions": {"": {"sessionId": "s", "branch": "b", "threadId": "t"}}}))
                .is_none()
        );
        assert!(
            parse(&json!({"sessions": {"one": {"sessionId": "", "branch": "b", "threadId": "t"}}}))
                .is_none()
        );
        assert!(parse(&json!({"metadata": []})).is_none());
    }

    #[test]
    fn accepts_nullable_and_boundary_values_and_rejects_oversized_metadata() {
        assert_eq!(
            parse(&json!({"description": " \t "})).and_then(|p| p.get("description").cloned()),
            Some(Value::Null)
        );
        assert_eq!(
            parse(&json!({"parentWorkItemId": null}))
                .and_then(|p| p.get("parentWorkItemId").cloned()),
            Some(Value::Null)
        );
        assert_eq!(
            parse(&json!({"metadata": null})).and_then(|p| p.get("metadata").cloned()),
            Some(Value::Null)
        );
        assert!(parse(&json!({"metadata": {"payload": "x".repeat(16_370)}})).is_some());
        assert!(parse(&json!({"metadata": {"payload": "x".repeat(16_371)}})).is_none());
    }
    #[test]
    fn zod_length_checks_count_unicode_points_and_accept_uppercase_stage_ids() {
        assert!(parse(&json!({"title": "😀".repeat(500)})).is_some());
        assert!(parse(&json!({"title": "😀".repeat(501)})).is_none());
        assert!(parse(&json!({"board": "😀".repeat(128)})).is_some());
        assert!(parse(&json!({"board": "😀".repeat(129)})).is_none());
        assert_eq!(
            parse(&json!({"stages":["Needs-Review"]})).and_then(|p| p.get("stages").cloned()),
            Some(json!(["Needs-Review"]))
        );
    }

    #[test]
    fn create_requires_title_and_valid_source_fields() -> Result<(), &'static str> {
        assert!(parse_create(&json!({"board":"work"})).is_none());
        let parsed = parse_create(&json!({
            "title":"  New card ",
            "externalSource": {
                "integrationId": "github",
                "type": "issue",
                "externalId": "23",
                "url": "",
                "workspaceId": "not a public create field"
            }
        }))
        .ok_or("valid source was rejected")?;
        assert_eq!(
            parsed["externalSource"],
            json!({"integrationId":"github", "type":"issue", "externalId":"23", "url":""})
        );
        assert!(parse_create(&json!({"title":"native", "externalSource":null})).is_some());
        assert!(
            parse_create(&json!({"title":"invalid", "externalSource":{"type":"issue"}})).is_none()
        );
        Ok(())
    }
}
