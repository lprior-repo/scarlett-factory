//! Revalidate a persisted linked arrival before dispatch. HTTP preflight evaluates the stored
//! payload, but an accepted queue receipt does not imply the stored payload is still valid.

use serde_json::{Map, Value};

use super::factory_http_snapshot::write_js_value;
use super::factory_intake_board_compile::identifier;
use super::factory_js_text::is_whitespace;

const SOURCES: &[&str] = &[
    "github-issue",
    "github-pr",
    "gitlab-issue",
    "gitlab-pr",
    "linear-issue",
    "jira-issue",
    "incidentio-follow-up",
    "github-dependabot-alert",
    "vanta-vulnerability",
    "detail-finding",
    "manual",
];
const FIELDS: &[&str] = &[
    "type",
    "idempotencyKey",
    "board",
    "source",
    "sourceKey",
    "claimKey",
    "title",
    "description",
    "url",
    "stage",
    "skipRules",
    "attachTo",
    "closesIssue",
    "metadata",
];
const MAX_JSON_DEPTH: u8 = 8;
const MAX_JSON_COLLECTION_SIZE: usize = 100;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct InvalidArrival(String);

fn invalid(message: &str) -> InvalidArrival {
    InvalidArrival(message.into())
}

pub(super) struct Arrival(Value);

impl Arrival {
    pub(super) fn value(&self) -> &Value {
        &self.0
    }
}

pub(super) fn normalize(mut raw: Value) -> Result<Arrival, InvalidArrival> {
    let fields = raw
        .as_object_mut()
        .ok_or_else(|| invalid("Factory rule decision must be an object."))?;
    if fields.get("type").and_then(Value::as_str) != Some("upsertLinkedWorkItem") {
        return Err(invalid("Factory rule decision type is invalid."));
    }
    exact_keys(fields, FIELDS, "Factory linked work item decision")?;
    if fields
        .get("skipRules")
        .is_some_and(|value| !value.is_boolean())
    {
        return Err(invalid(
            "Factory linked work item skipRules must be a boolean.",
        ));
    }
    match fields.get("url") {
        Some(Value::Null) => {}
        Some(Value::String(url))
            if (url.starts_with("https://") || url.starts_with("http://"))
                && url.encode_utf16().take(2049).count() <= 2048 => {}
        _ => return Err(invalid("Factory linked work item URL is invalid.")),
    }
    if let Some(metadata) = fields.get_mut("metadata") {
        let normalized = normalize_json(std::mem::take(metadata))?;
        if !normalized.is_object() {
            return Err(invalid("Rule metadata must be an object."));
        }
        let mut serialized = String::new();
        write_js_value(&normalized, &mut serialized);
        if serialized.encode_utf16().take(16_385).count() > 16_384 {
            return Err(invalid("Rule metadata is too large."));
        }
        *metadata = normalized;
    }
    reference(fields, "attachTo")?;
    reference(fields, "closesIssue")?;
    trim_field(
        fields,
        "idempotencyKey",
        "Factory decision idempotencyKey",
        256,
    )?;
    board_identifier(fields, "board", "Factory linked work item board")?;
    if !fields
        .get("source")
        .and_then(Value::as_str)
        .is_some_and(|source| SOURCES.contains(&source))
    {
        return Err(invalid("Factory linked work item source is invalid."));
    }
    trim_field(
        fields,
        "sourceKey",
        "Factory linked work item sourceKey",
        256,
    )?;
    trim_field(fields, "title", "Factory linked work item title", 512)?;
    if fields.contains_key("description") {
        trim_field(
            fields,
            "description",
            "Factory linked work item description",
            8000,
        )?;
    }
    board_identifier(fields, "stage", "Factory linked work item stage")?;
    fields.shift_remove("claimKey");
    if fields.get("skipRules") == Some(&Value::Bool(false)) {
        fields.shift_remove("skipRules");
    }
    Ok(Arrival(raw))
}

fn exact_keys(
    fields: &Map<String, Value>,
    allowed: &[&str],
    label: &str,
) -> Result<(), InvalidArrival> {
    if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(InvalidArrival(format!(
            "{label} contains an unsupported field."
        )));
    }
    Ok(())
}

fn reference(fields: &mut Map<String, Value>, key: &'static str) -> Result<(), InvalidArrival> {
    let Some(reference) = fields.get_mut(key) else {
        return Ok(());
    };
    let reference = reference.as_object_mut().ok_or_else(|| {
        InvalidArrival(format!("Factory linked work item {key} must be an object."))
    })?;
    if reference.keys().any(|key| key != "workItemId") {
        return Err(InvalidArrival(format!(
            "Factory linked work item {key} contains an unsupported field."
        )));
    }
    let label = if key == "attachTo" {
        "Factory linked work item attachTo.workItemId"
    } else {
        "Factory linked work item closesIssue.workItemId"
    };
    trim_field(reference, "workItemId", label, 128)
}

fn board_identifier(
    fields: &Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<(), InvalidArrival> {
    if fields
        .get(key)
        .and_then(Value::as_str)
        .is_some_and(identifier)
    {
        Ok(())
    } else {
        Err(InvalidArrival(format!("{label} is invalid.")))
    }
}

fn trim_field(
    fields: &mut Map<String, Value>,
    key: &str,
    label: &str,
    limit: usize,
) -> Result<(), InvalidArrival> {
    let Some(Value::String(value)) = fields.get_mut(key) else {
        return Err(InvalidArrival(format!("{label} must be a string.")));
    };
    let trimmed = value.trim_matches(is_whitespace);
    if trimmed.is_empty() || trimmed.encode_utf16().take(limit + 1).count() > limit {
        return Err(InvalidArrival(format!("{label} is invalid.")));
    }
    if trimmed.len() != value.len() {
        *value = trimmed.to_owned();
    }
    Ok(())
}

fn sensitive(key: &str) -> bool {
    [
        "authorization",
        "cookie",
        "credential",
        "password",
        "secret",
        "token",
    ]
    .into_iter()
    .any(|word| {
        key.as_bytes()
            .windows(word.len())
            .any(|part| part.eq_ignore_ascii_case(word.as_bytes()))
    })
}

/// Explicit bounded depth-first traversal. Visit members in their input order; the first invalid
/// member determines the failure, and secrets are replaced without traversing their values.
fn normalize_json(root: Value) -> Result<Value, InvalidArrival> {
    enum Visit {
        Node(Value, u8),
        Member(String, Value, u8),
        Key(String),
        Array(usize),
        Object(usize),
    }
    let mut visits = vec![Visit::Node(root, 0)];
    let mut values = Vec::new();
    let mut keys = Vec::new();
    while let Some(visit) = visits.pop() {
        match visit {
            Visit::Node(Value::Array(items), depth) => {
                if depth >= MAX_JSON_DEPTH {
                    return Err(invalid("Rule metadata is not bounded JSON."));
                }
                if items.len() > MAX_JSON_COLLECTION_SIZE {
                    return Err(invalid("Rule metadata contains too many entries."));
                }
                visits.push(Visit::Array(items.len()));
                visits.extend(
                    items
                        .into_iter()
                        .rev()
                        .map(|item| Visit::Node(item, depth + 1)),
                );
            }
            Visit::Node(Value::Object(members), depth) => {
                if depth >= MAX_JSON_DEPTH {
                    return Err(invalid("Rule metadata is not bounded JSON."));
                }
                if members.len() > MAX_JSON_COLLECTION_SIZE {
                    return Err(invalid("Rule metadata contains too many fields."));
                }
                visits.push(Visit::Object(members.len()));
                visits.extend(
                    members
                        .into_iter()
                        .rev()
                        .map(|(key, value)| Visit::Member(key, value, depth + 1)),
                );
            }
            Visit::Node(value, _) => values.push(value),
            Visit::Member(key, value, depth) => {
                let trimmed = key.trim_matches(is_whitespace);
                if !identifier(trimmed) {
                    return Err(invalid("Rule metadata key is invalid."));
                }
                let key = if trimmed.len() == key.len() {
                    key
                } else {
                    trimmed.to_owned()
                };
                if sensitive(&key) {
                    keys.push(key);
                    values.push(Value::String("[REDACTED]".into()));
                } else {
                    visits.push(Visit::Key(key));
                    visits.push(Visit::Node(value, depth));
                }
            }
            Visit::Key(key) => keys.push(key),
            Visit::Array(length) => {
                let array = values.drain(values.len() - length..).collect();
                values.push(Value::Array(array));
            }
            Visit::Object(length) => {
                let object = keys
                    .drain(keys.len() - length..)
                    .zip(values.drain(values.len() - length..))
                    .collect();
                values.push(Value::Object(object));
            }
        }
    }
    // A root visit always leaves one value, including for an empty array or object.
    values
        .pop()
        .ok_or_else(|| invalid("Rule metadata is not bounded JSON."))
}
