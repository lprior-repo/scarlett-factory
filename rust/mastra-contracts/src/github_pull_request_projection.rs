//! GitHub REST pull-request and check-result projections from Factory.

use serde_json::{Map, Value, json};

/// Projects one GitHub REST pull-request payload into Factory's pull-request record.
pub fn project_pull_request(payload: &Value) -> Result<Value, &'static str> {
    let object = payload
        .as_object()
        .ok_or("pull request must be an object")?;
    let base = object
        .get("base")
        .and_then(Value::as_object)
        .ok_or("base.ref is required")?;
    let head = object
        .get("head")
        .and_then(Value::as_object)
        .ok_or("head.ref and head.sha are required")?;
    let mut result = Map::new();
    put(
        &mut result,
        "id",
        Some(json!(js_string(object.get("number")))),
    );
    put(&mut result, "title", object.get("title").cloned());
    put(&mut result, "url", object.get("html_url").cloned());
    put(
        &mut result,
        "author",
        Some(
            object
                .get("user")
                .and_then(|user| user.get("login"))
                .filter(|value| !value.is_null())
                .cloned()
                .map_or(Value::Null, |value| value),
        ),
    );
    result.insert(
        "assignees".into(),
        Value::Array(login_values(object.get("assignees"))),
    );
    result.insert(
        "requestedReviewers".into(),
        Value::Array(login_values(object.get("requested_reviewers"))),
    );
    result.insert(
        "labels".into(),
        Value::Array(label_values(object.get("labels"))),
    );
    result.insert("body".into(), json!(nonblank_body(object.get("body"))));
    result.insert(
        "state".into(),
        json!(
            if object.get("state").and_then(Value::as_str) == Some("closed") {
                "closed"
            } else {
                "open"
            }
        ),
    );
    result.insert(
        "draft".into(),
        object
            .get("draft")
            .filter(|value| !value.is_null())
            .cloned()
            .map_or(json!(false), |value| value),
    );
    result.insert(
        "merged".into(),
        object
            .get("merged")
            .filter(|value| !value.is_null())
            .cloned()
            .map_or(json!(js_truthy(object.get("merged_at"))), |value| value),
    );
    result.insert(
        "mergeable".into(),
        object
            .get("mergeable")
            .filter(|value| value.is_boolean())
            .cloned()
            .map_or(Value::Null, |value| value),
    );
    put(&mut result, "baseBranch", base.get("ref").cloned());
    put(&mut result, "headBranch", head.get("ref").cloned());
    put(&mut result, "headSha", head.get("sha").cloned());
    put(&mut result, "createdAt", object.get("created_at").cloned());
    put(&mut result, "updatedAt", object.get("updated_at").cloned());
    Ok(Value::Object(result))
}

/// Projects the API response from either `checks.create` or `repos.createCommitStatus`.
pub fn project_commit_check_response(data: &Value, input: &Value, status_api: bool) -> Value {
    let mut result = Map::new();
    result.insert("id".into(), json!(js_string(data.get("id"))));
    let name = if status_api {
        input.get("name")
    } else {
        data.get("name")
    };
    let head_sha = if status_api {
        input.get("headSha")
    } else {
        data.get("head_sha")
    };
    let url = if status_api {
        data.get("target_url")
    } else {
        data.get("html_url")
    };
    put(&mut result, "name", name.cloned());
    put(&mut result, "headSha", head_sha.cloned());
    put(&mut result, "status", input.get("status").cloned());
    put(&mut result, "url", url.cloned());
    Value::Object(result)
}

fn put(result: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        result.insert(key.to_owned(), value);
    }
}

fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(value)) => value.to_string(),
        Some(Value::Array(_)) => String::new(),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::Bool(true) | Value::Array(_) | Value::Object(_)) => true,
    }
}

fn login_values(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item.get("login")
                .and_then(Value::as_str)
                .filter(|login| !login.is_empty())
                .map(|login| json!(login))
        })
        .collect()
}

fn label_values(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|label| match label {
            Value::String(text) => Some(json!(text)),
            _ => label
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(|name| json!(name)),
        })
        .collect()
}

fn nonblank_body(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|body| !body.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::{project_commit_check_response, project_pull_request};
    use serde_json::Value;

    #[test]
    fn pull_request_projections_match_node_oracle() -> Result<(), Box<dyn std::error::Error>> {
        let records = include_str!("../parity/github_pull_request_projection.jsonl");
        for record in records
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        {
            if record.get("error").is_some() {
                assert!(
                    project_pull_request(&record["input"]).is_err(),
                    "{}",
                    record["case"]
                );
            } else {
                assert_eq!(
                    project_pull_request(&record["input"])?,
                    record["expected"],
                    "{}",
                    record["case"]
                );
            }
        }
        Ok(())
    }

    #[test]
    fn commit_check_projection_selects_provider_specific_fields() {
        let check = project_commit_check_response(
            &serde_json::json!({"id": 9, "name": "CI", "head_sha": "abc", "html_url": "check"}),
            &serde_json::json!({"name": "input", "headSha": "sha", "status": "success"}),
            false,
        );
        assert_eq!(
            check,
            serde_json::json!({"id":"9","name":"CI","headSha":"abc","status":"success","url":"check"})
        );
        let status = project_commit_check_response(
            &serde_json::json!({"id": 10, "target_url": "status"}),
            &serde_json::json!({"name": "input", "headSha": "sha", "status": "failure"}),
            true,
        );
        assert_eq!(
            status,
            serde_json::json!({"id":"10","name":"input","headSha":"sha","status":"failure","url":"status"})
        );
    }
}
