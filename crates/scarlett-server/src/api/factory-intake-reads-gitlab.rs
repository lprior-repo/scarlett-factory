use scarlett_core::contracts::gitlab_api_issue_normalization::normalize_issue;
use scarlett_core::contracts::gitlab_page_cursor::{decode_page_cursor, encode_page_cursor};
use scarlett_core::contracts::gitlab_reference::{
    SourceReference, decode_source_id, encode_canonical_source_id, encode_issue_reference,
};
use scarlett_runtime::github::js::js_number_string;
use serde_json::{Map, Value, json};

use super::{Page, ordered};

const ISSUES_PAGE_SIZE: usize = 30;

fn js_to_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => js_number_string(number.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Null) | None => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_to_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

pub(super) async fn list_items(
    client: &super::super::gitlab::DirectGitLab,
    source_ids: &[Value],
    cursor: Option<&str>,
) -> Result<Page, String> {
    let sources: Vec<SourceReference> = source_ids
        .iter()
        .filter_map(|source_id| source_id.as_str().and_then(decode_source_id))
        .collect();
    if sources.is_empty() {
        return empty_page();
    }
    let Some(current) = decode_page_cursor(cursor) else {
        return empty_page();
    };
    let source_index = current.source as usize;
    if source_index >= sources.len() {
        return empty_page();
    }
    let source = &sources[source_index];
    let page = if current.page > 0.0 {
        current.page as i64
    } else {
        1
    };
    let (host, project_path, issues) = client.intake_issues(source, page, ISSUES_PAGE_SIZE).await?;
    let issues: Vec<Map<String, Value>> = issues
        .into_iter()
        .map(normalize_issue)
        .collect::<Result<_, _>>()
        .map_err(str::to_owned)?;
    let next_cursor = if issues.len() == ISSUES_PAGE_SIZE {
        Some(cursor_token(source_index, page + 1))
    } else if source_index + 1 < sources.len() {
        Some(cursor_token(source_index + 1, 1))
    } else {
        None
    };
    let source_id = encode_canonical_source_id(host, &source.project_id);
    let items = issues
        .iter()
        .map(|issue| {
            issue_item(
                issue,
                host,
                &source.project_id,
                &project_path,
                host,
                &source_id,
            )
        })
        .collect();
    Ok(Page { items, next_cursor })
}

pub(super) fn issue_item(
    issue: &Map<String, Value>,
    host: &str,
    project_id: &str,
    project_path: &str,
    label: &str,
    source_id: &str,
) -> Map<String, Value> {
    let iid = js_to_string(issue.get("iid"));
    let external_id = encode_issue_reference(&json!({
        "version": 2,
        "host": host,
        "projectId": project_id,
        "issueIid": issue.get("iid").cloned().unwrap_or(Value::Null),
    }))
    .unwrap_or_default();
    let mut label_colors = Map::new();
    if let Some(Value::Array(details)) = issue.get("labelDetails") {
        for detail in details {
            if let Some(name) = detail.get("name").and_then(Value::as_str) {
                label_colors.insert(
                    name.to_owned(),
                    detail.get("color").cloned().unwrap_or(Value::Null),
                );
            }
        }
    }
    ordered(&[
        (
            "source",
            Value::Object(ordered(&[
                ("type", json!("issue")),
                ("externalId", Value::String(external_id)),
                ("url", issue.get("web_url").cloned().unwrap_or(Value::Null)),
            ])),
        ),
        ("sourceId", Value::String(source_id.to_owned())),
        (
            "title",
            Value::String(format!(
                "{project_path}#{iid}: {}",
                js_to_string(issue.get("title"))
            )),
        ),
        ("status", issue.get("state").cloned().unwrap_or(Value::Null)),
        (
            "labels",
            issue
                .get("labels")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        ),
        ("assignee", display_name(issue.get("assignee"))),
        (
            "createdAt",
            issue.get("created_at").cloned().unwrap_or(Value::Null),
        ),
        (
            "updatedAt",
            issue.get("updated_at").cloned().unwrap_or(Value::Null),
        ),
        (
            "metadata",
            Value::Object(ordered(&[
                ("identifier", Value::String(format!("{project_path}#{iid}"))),
                ("projectId", Value::String(project_id.to_owned())),
                ("projectPath", Value::String(project_path.to_owned())),
                ("connectionId", json!("direct")),
                ("accountLabel", Value::String(label.to_owned())),
                ("labelColors", Value::Object(label_colors)),
            ])),
        ),
    ])
}

fn empty_page() -> Result<Page, String> {
    Ok(Page {
        items: Vec::new(),
        next_cursor: None,
    })
}

fn cursor_token(source: usize, page: i64) -> String {
    encode_page_cursor(&json!({"source": source, "page": page}))
}

fn display_name(user: Option<&Value>) -> Value {
    let Some(user) = user else {
        return Value::Null;
    };
    let name = user
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty());
    name.or_else(|| user.get("username").and_then(Value::as_str))
        .map(|text| Value::String(text.to_owned()))
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_name_follows_original() {
        assert_eq!(
            display_name(Some(&json!({"name": "  Git Lab  "}))),
            json!("Git Lab")
        );
        assert_eq!(
            display_name(Some(&json!({"name": "   ", "username": "nameless"}))),
            json!("nameless")
        );
        assert_eq!(display_name(None), Value::Null);
    }
}
