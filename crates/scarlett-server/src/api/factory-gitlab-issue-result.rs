use scarlett_core::contracts::js_json::write_js_value;
use serde_json::{Map, Value};

use super::super::factory_js_text::is_whitespace;

pub(super) fn project_issue(
    project_path: Option<&str>,
    issue: &Map<String, Value>,
    notes: &[Value],
) -> Result<Value, &'static str> {
    let assignees = array(
        issue.get("assignees"),
        "issue.assignees?.map is not a function",
    )?
    .iter()
    .map(|user| display_name(Some(user)))
    .filter_map(|name| name.transpose())
    .collect::<Result<Vec<_>, _>>()?;
    let label_details = array(
        issue.get("labelDetails"),
        "(issue.labelDetails ?? []).map is not a function",
    )?;
    let description = match issue.get("description") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            Some(text.trim_matches(is_whitespace)).filter(|text| !text.is_empty())
        }
        Some(_) => return Err("issue.description?.trim is not a function"),
    };
    let id = issue
        .get("iid")
        .map_or_else(|| String::from("undefined"), js_string);
    let identifier = format!("{}#{id}", project_path.unwrap_or("undefined"));
    let assignee = display_name(issue.get("assignee"))?
        .or_else(|| assignees.first().cloned())
        .unwrap_or(Value::Null);
    let mut result = Map::new();
    result.insert("id".into(), Value::String(id));
    result.insert("identifier".into(), Value::String(identifier));
    insert_if_present(&mut result, "title", issue.get("title"));
    insert_if_present(&mut result, "url", issue.get("web_url"));
    result.insert(
        "author".into(),
        display_name(issue.get("author"))?.unwrap_or(Value::Null),
    );
    result.insert(
        "authorUsername".into(),
        issue
            .get("author")
            .and_then(|user| user.get("username"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    insert_if_present(&mut result, "state", issue.get("state"));
    result.insert(
        "stateType".into(),
        Value::String(
            if issue.get("state").and_then(Value::as_str) == Some("closed") {
                "completed"
            } else {
                "unstarted"
            }
            .into(),
        ),
    );
    let priority = issue
        .get("weight")
        .filter(|weight| weight.is_number())
        .map(js_string);
    result.insert(
        "priority".into(),
        priority.map_or(Value::Null, Value::String),
    );
    result.insert("assignee".into(), assignee);
    result.insert("assignees".into(), Value::Array(assignees));
    if let Some(project_path) = project_path {
        result.insert("source".into(), Value::String(project_path.into()));
    }
    result.insert(
        "labels".into(),
        issue
            .get("labels")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    );
    result.insert("labelColors".into(), label_colors(label_details)?);
    result.insert(
        "commentCount".into(),
        issue
            .get("user_notes_count")
            .cloned()
            .unwrap_or(Value::Null),
    );
    insert_if_present(&mut result, "createdAt", issue.get("created_at"));
    insert_if_present(&mut result, "updatedAt", issue.get("updated_at"));
    result.insert(
        "description".into(),
        description.map_or(Value::Null, |text| Value::String(text.into())),
    );
    let comments = notes
        .iter()
        .filter(|note| !note.get("system").is_some_and(truthy))
        .map(project_note)
        .collect::<Result<Vec<_>, _>>()?;
    result.insert("comments".into(), Value::Array(comments));
    Ok(Value::Object(result))
}

pub(super) fn array<'a>(
    value: Option<&'a Value>,
    message: &'static str,
) -> Result<&'a [Value], &'static str> {
    match value {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(values)) => Ok(values),
        Some(_) => Err(message),
    }
}

fn display_name(user: Option<&Value>) -> Result<Option<Value>, &'static str> {
    if let Some(name) = trimmed_name(user)? {
        return Ok(Some(Value::String(name.into())));
    }
    Ok(user
        .and_then(|user| user.get("username"))
        .filter(|value| truthy(value))
        .cloned())
}

fn label_colors(details: &[Value]) -> Result<Value, &'static str> {
    let mut colors = Map::new();
    for detail in details {
        if detail.is_null() {
            return Err("Cannot read properties of null (reading 'name')");
        }
        let key = detail
            .get("name")
            .map_or_else(|| "undefined".into(), js_string);
        if let Some(color) = detail.get("color") {
            colors.insert(key, color.clone());
        } else {
            colors.shift_remove(&key);
        }
    }
    Ok(Value::Object(colors))
}

fn project_note(note: &Value) -> Result<Value, &'static str> {
    if note.is_null() {
        return Err("Cannot read properties of null (reading 'system')");
    }
    let mut comment = Map::new();
    comment.insert(
        "author".into(),
        display_name(note.get("author"))?.unwrap_or(Value::Null),
    );
    insert_if_present(&mut comment, "body", note.get("body"));
    insert_if_present(&mut comment, "createdAt", note.get("created_at"));
    Ok(Value::Object(comment))
}

pub(super) fn insert_if_present(map: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        map.insert(key.into(), value.clone());
    }
}

pub(super) fn trimmed_name(user: Option<&Value>) -> Result<Option<&str>, &'static str> {
    let Some(name) = user
        .and_then(|user| user.get("name"))
        .filter(|value| !value.is_null())
    else {
        return Ok(None);
    };
    let name = name
        .as_str()
        .ok_or("user?.name?.trim is not a function")?
        .trim_matches(is_whitespace);
    Ok((!name.is_empty()).then_some(name))
}

pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn js_string(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Array(values) => values
            .iter()
            .map(|value| {
                if value.is_null() {
                    String::new()
                } else {
                    js_string(value)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
        _ => {
            let mut text = String::new();
            write_js_value(value, &mut text);
            text
        }
    }
}

#[cfg(test)]
mod tests {
    use super::project_issue;
    use scarlett_core::contracts::gitlab_api_issue_normalization::normalize_issue;
    use serde_json::{Value, json};

    fn project(project_path: &str, issue: Value, notes: &[Value]) -> Result<Value, &'static str> {
        project_issue(Some(project_path), &normalize_issue(issue)?, notes)
    }

    #[test]
    fn projects_intake_fields_colors_unicode_whitespace_and_non_system_comments() {
        let issue = json!({
            "iid": 7,
            "title": "Bug",
            "web_url": "https://gitlab.example/group/repo/-/issues/7",
            "author": {"name": "\u{feff} Ada Lovelace \u{feff}", "username": "ada"},
            "assignee": {"name": "  ", "username": ""},
            "assignees": [{"name": " Grace ", "username": "grace"}],
            "state": "closed",
            "weight": 0,
            "labels": ["bug", {"name": "urgent", "color": "#ff0000"}],
            "description": "\u{feff} details  \u{feff}",
            "user_notes_count": 2,
            "created_at": "created",
            "updated_at": "updated"
        });
        let notes = [
            json!({"system": true, "body": "state changed"}),
            json!({"system": false, "author": {"name": " Sam "}, "body": "hello", "created_at": "now"}),
        ];
        let actual = project("group/repo", issue, &notes);
        assert_eq!(
            actual,
            Ok(json!({
                "id": "7", "identifier": "group/repo#7", "title": "Bug",
                "url": "https://gitlab.example/group/repo/-/issues/7", "author": "Ada Lovelace",
                "authorUsername": "ada", "state": "closed", "stateType": "completed",
                "priority": "0", "assignee": "Grace", "assignees": ["Grace"],
                "source": "group/repo", "labels": ["bug", "urgent"],
                "labelColors": {"urgent": "#ff0000"}, "commentCount": 2,
                "createdAt": "created", "updatedAt": "updated", "description": "details",
                "comments": [{"author": "Sam", "body": "hello", "createdAt": "now"}]
            }))
        );
    }

    #[test]
    fn preserves_null_fallbacks_and_empty_description_and_omits_missing_properties() {
        let actual = project("p", json!({"iid": 1, "description": " \u{feff} "}), &[]);
        assert_eq!(
            actual,
            Ok(json!({
                "id": "1", "identifier": "p#1", "author": null, "authorUsername": null,
                "stateType": "unstarted", "priority": null, "assignee": null, "assignees": [],
                "source": "p", "labels": [], "labelColors": {}, "commentCount": null,
                "description": null, "comments": []
            }))
        );
    }

    #[test]
    fn rejects_malformed_assignee_and_note_shapes_at_the_operation_boundary() {
        assert_eq!(
            project("p", json!({"iid": 1, "assignees": {}}), &[]),
            Err("issue.assignees?.map is not a function")
        );
        assert_eq!(
            project("p", json!({"iid": 1}), &[json!(null)]),
            Err("Cannot read properties of null (reading 'system')")
        );
    }
}
