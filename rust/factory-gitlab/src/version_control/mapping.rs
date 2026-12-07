//! Port of `toPullRequest` and its helpers. A key absent from the GitLab payload is omitted from
//! the output (JS `undefined`); a present `null` is passed through.

use serde_json::{Map, Value};

use factory_reconcile::config::js_trim;

/// `String(value)` for the id fields: an absent key stringifies to `"undefined"`.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => "null".to_string(),
        Some(other) => other.to_string(),
    }
}

/// JS truthiness of a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Port of `displayName`: the raw username when truthy, else the trimmed name, else null.
pub fn display_name(user: Option<&Value>) -> Value {
    if let Some(username) = user
        .and_then(|user| user.get("username"))
        .filter(|username| truthy(username))
    {
        return username.clone();
    }
    user.and_then(|user| user.get("name"))
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|name| !name.is_empty())
        .map_or(Value::Null, |name| Value::String(name.to_string()))
}

fn has_draft_prefix(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    lower.starts_with("draft:") || lower.starts_with("[draft]")
}

/// Port of `isDraft`: `draft ?? work_in_progress ?? title`, returning the raw value.
pub fn is_draft(merge_request: &Value) -> Value {
    let present = |key: &str| {
        merge_request
            .get(key)
            .filter(|value| !value.is_null())
            .cloned()
    };
    present("draft")
        .or_else(|| present("work_in_progress"))
        .unwrap_or_else(|| {
            let title = merge_request.get("title").and_then(Value::as_str);
            Value::Bool(title.is_some_and(has_draft_prefix))
        })
}

fn mergeable_state(status: Option<&Value>) -> Value {
    match status.and_then(Value::as_str) {
        Some("can_be_merged") => Value::Bool(true),
        Some("cannot_be_merged") => Value::Bool(false),
        _ => Value::Null,
    }
}

fn body(description: Option<&Value>) -> Value {
    match description.and_then(Value::as_str) {
        Some(text) if !js_trim(text).is_empty() => Value::String(text.to_string()),
        _ => Value::Null,
    }
}

/// Maps a user array to usernames; a non-array field is omitted entirely.
fn usernames(users: Option<&Value>) -> Option<Value> {
    let Some(Value::Array(users)) = users else {
        return None;
    };
    Some(Value::Array(
        users
            .iter()
            .map(|user| user.get("username").cloned().unwrap_or(Value::Null))
            .collect(),
    ))
}

fn copy_present(source: &Value, target: &mut Map<String, Value>, from: &str, to: &str) {
    if let Some(value) = source.get(from) {
        target.insert(to.to_string(), value.clone());
    }
}

fn copy_optional(target: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        target.insert(key.to_string(), value);
    }
}

/// Port of `toPullRequest`.
pub fn to_pull_request(merge_request: &Value) -> Value {
    let mut out = Map::new();
    let state = merge_request.get("state").and_then(Value::as_str);
    let merged = state == Some("merged") || merge_request.get("merged_at").is_some_and(truthy);
    out.insert(
        "id".into(),
        Value::String(js_string(merge_request.get("iid"))),
    );
    copy_present(merge_request, &mut out, "title", "title");
    copy_present(merge_request, &mut out, "web_url", "url");
    out.insert("author".into(), display_name(merge_request.get("author")));
    copy_optional(
        &mut out,
        "assignees",
        usernames(merge_request.get("assignees")),
    );
    copy_optional(
        &mut out,
        "requestedReviewers",
        usernames(merge_request.get("reviewers")),
    );
    copy_present(merge_request, &mut out, "labels", "labels");
    out.insert("body".into(), body(merge_request.get("description")));
    let closed = matches!(state, Some("closed" | "merged"));
    out.insert(
        "state".into(),
        Value::String(if closed { "closed" } else { "open" }.into()),
    );
    out.insert("draft".into(), is_draft(merge_request));
    out.insert("merged".into(), Value::Bool(merged));
    out.insert(
        "mergeable".into(),
        mergeable_state(merge_request.get("merge_status")),
    );
    copy_present(merge_request, &mut out, "target_branch", "baseBranch");
    copy_present(merge_request, &mut out, "source_branch", "headBranch");
    copy_present(merge_request, &mut out, "sha", "headSha");
    copy_present(merge_request, &mut out, "created_at", "createdAt");
    copy_present(merge_request, &mut out, "updated_at", "updatedAt");
    Value::Object(out)
}
