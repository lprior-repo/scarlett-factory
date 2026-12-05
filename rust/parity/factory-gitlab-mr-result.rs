//! Pure merge-request result projection for `/web/gitlab/projects/:id/prs/:number`.
//! Pinned Factory: GitLab `routes.js:372–415`, `version-control.js:558–598`.

use serde_json::{Map, Value};

use super::super::factory_js_text::is_whitespace;

pub(super) fn project_merge_request(number: u64, upstream: &Value) -> Result<Value, &'static str> {
    if upstream.is_null() {
        return Err("Cannot read properties of null (reading 'iid')");
    }
    let mut result = Map::new();
    result.insert("number".to_owned(), Value::from(number));
    insert_if_present(&mut result, "title", upstream.get("title"));
    insert_if_present(&mut result, "url", upstream.get("web_url"));
    result.insert("author".to_owned(), display_name(upstream.get("author"))?);
    result.insert(
        "assignees".to_owned(),
        mapped_usernames(
            upstream.get("assignees"),
            "mergeRequest.assignees?.map is not a function",
        )?,
    );
    result.insert(
        "requestedReviewers".to_owned(),
        mapped_usernames(
            upstream.get("reviewers"),
            "mergeRequest.reviewers?.map is not a function",
        )?,
    );
    insert_if_present(&mut result, "baseBranch", upstream.get("target_branch"));
    insert_if_present(&mut result, "headBranch", upstream.get("source_branch"));
    insert_if_present(&mut result, "createdAt", upstream.get("created_at"));
    insert_if_present(&mut result, "updatedAt", upstream.get("updated_at"));
    result.insert(
        "description".to_owned(),
        description(upstream.get("description"))?,
    );
    Ok(Value::Object(result))
}

fn insert_if_present(result: &mut Map<String, Value>, name: &str, value: Option<&Value>) {
    if let Some(value) = value {
        result.insert(name.to_owned(), value.clone());
    }
}

fn display_name(user: Option<&Value>) -> Result<Value, &'static str> {
    let Some(user) = user.filter(|value| !value.is_null()) else {
        return Ok(Value::Null);
    };
    let username = user.get("username");
    if let Some(username) = username.filter(|value| js_truthy(value)) {
        return Ok(username.clone());
    }
    let Some(name) = user.get("name").filter(|value| !value.is_null()) else {
        return Ok(Value::Null);
    };
    let Some(name) = name.as_str() else {
        return Err("user?.name?.trim is not a function");
    };
    let trimmed = name.trim_matches(is_whitespace);
    Ok(if trimmed.is_empty() {
        Value::Null
    } else {
        Value::String(trimmed.to_owned())
    })
}

fn mapped_usernames(
    value: Option<&Value>,
    invalid_array: &'static str,
) -> Result<Value, &'static str> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(Value::Array(Vec::new()));
    };
    let Some(users) = value.as_array() else {
        return Err(invalid_array);
    };
    users
        .iter()
        .map(|user| {
            if user.is_null() {
                return Err("Cannot read properties of null (reading 'username')");
            }
            Ok(user.get("username").cloned().unwrap_or(Value::Null))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

fn description(value: Option<&Value>) -> Result<Value, &'static str> {
    let Some(value) = value else {
        return Ok(Value::Null);
    };
    if value.is_null() {
        return Ok(Value::Null);
    }
    let Some(text) = value.as_str() else {
        return Err("mergeRequest.description?.trim is not a function");
    };
    Ok(if text.trim_matches(is_whitespace).is_empty() {
        Value::Null
    } else {
        value.clone()
    })
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::project_merge_request;
    use serde_json::{Value, json};

    #[test]
    fn projects_route_fields_and_keeps_description_whitespace() {
        let input = json!({
            "iid": 91,
            "title": "Draft: Update",
            "web_url": "https://gitlab.test/group/repo/-/merge_requests/91",
            "author": {"username": "", "name": "  Ada Lovelace  "},
            "assignees": [{"username": "first"}, {"username": "second"}],
            "reviewers": [{"username": "reviewer"}],
            "target_branch": "main",
            "source_branch": "feature",
            "created_at": "created",
            "updated_at": "updated",
            "description": "  preserve surrounding whitespace  "
        });
        assert_eq!(
            project_merge_request(7, &input),
            Ok(json!({
                "number": 7,
                "title": "Draft: Update",
                "url": "https://gitlab.test/group/repo/-/merge_requests/91",
                "author": "Ada Lovelace",
                "assignees": ["first", "second"],
                "requestedReviewers": ["reviewer"],
                "baseBranch": "main",
                "headBranch": "feature",
                "createdAt": "created",
                "updatedAt": "updated",
                "description": "  preserve surrounding whitespace  "
            }))
        );
    }

    #[test]
    fn absent_fields_are_omitted_but_explicit_nulls_survive() {
        let input = json!({
            "title": null,
            "web_url": "u",
            "author": {"username": "ada", "name": "ignored"},
            "assignees": null,
            "reviewers": [],
            "target_branch": null,
            "description": " \t\n "
        });
        let result = project_merge_request(3, &input);
        assert_eq!(
            result,
            Ok(json!({
                "number": 3,
                "title": null,
                "url": "u",
                "author": "ada",
                "assignees": [],
                "requestedReviewers": [],
                "baseBranch": null,
                "description": null
            }))
        );
        let absent = project_merge_request(3, &json!({"author": null}));
        assert_eq!(
            absent,
            Ok(json!({
                "number": 3,
                "author": null,
                "assignees": [],
                "requestedReviewers": [],
                "description": null
            }))
        );
        if let Ok(Value::Object(object)) = absent {
            assert!(!object.contains_key("headBranch"));
            assert!(!object.contains_key("updatedAt"));
        }
    }

    #[test]
    fn malformed_values_fail_only_at_original_mapping_operations() {
        assert!(project_merge_request(1, &json!({"author": {"name": 4}})).is_err());
        assert!(project_merge_request(1, &json!({"assignees": {}})).is_err());
        assert!(project_merge_request(1, &json!({"reviewers": [null]})).is_err());
        assert!(project_merge_request(1, &json!({"description": false})).is_err());
        assert_eq!(
            project_merge_request(1, &json!({"author": {"username": "n", "name": 4}})),
            Ok(json!({
                "number": 1,
                "author": "n",
                "assignees": [],
                "requestedReviewers": [],
                "description": null
            }))
        );
    }
}
