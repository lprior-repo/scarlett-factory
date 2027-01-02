use serde_json::{Map, Number, Value};

use crate::contracts::gitlab_reference::decode_source_id;

const POLLED_ACTOR: &str = "__factory_poll__";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub fn positive_id(value: &Value) -> Option<u64> {
    if !js_truthy(value) {
        return None;
    }
    let text = js_string(value)?;
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let digits = match text.strip_prefix('0') {
        Some(digits) => digits,
        None => &text,
    };
    if digits.len() != text.len() || digits.is_empty() {
        return None;
    }
    let id = match text.parse::<u64>() {
        Ok(id) => id,
        Err(_) => return None,
    };
    (id > 0 && id <= MAX_SAFE_INTEGER).then_some(id)
}

fn merge_request_attributes(merge_request: &Value, iid: Value) -> Map<String, Value> {
    let mut object_attributes = Map::new();
    object_attributes.insert("iid".to_owned(), iid);
    object_attributes.insert("action".to_owned(), Value::String("open".to_owned()));
    object_attributes.insert("state".to_owned(), Value::String("opened".to_owned()));
    copy_if_present(merge_request, "title", &mut object_attributes);
    copy_if_present(merge_request, "url", &mut object_attributes);
    copy_if_present_as(
        merge_request,
        "createdAt",
        "created_at",
        &mut object_attributes,
    );
    copy_if_present_as(
        merge_request,
        "updatedAt",
        "updated_at",
        &mut object_attributes,
    );
    copy_if_present_as(
        merge_request,
        "headBranch",
        "source_branch",
        &mut object_attributes,
    );
    if merge_request.get("author").is_some_and(js_truthy) {
        object_attributes.insert(
            "author".to_owned(),
            username_object(merge_request.get("author")),
        );
    }
    copy_if_present_as(
        merge_request,
        "baseBranch",
        "target_branch",
        &mut object_attributes,
    );
    copy_if_present_as(merge_request, "draft", "draft", &mut object_attributes);
    object_attributes.insert(
        "assignees".to_owned(),
        usernames(merge_request.get("assignees")),
    );
    object_attributes.insert(
        "reviewers".to_owned(),
        usernames(merge_request.get("requestedReviewers")),
    );
    object_attributes.insert("labels".to_owned(), labels_or_empty(merge_request));
    object_attributes
}

fn labels_or_empty(value: &Value) -> Value {
    match value
        .get("labels")
        .filter(|labels| !labels.is_null())
        .cloned()
    {
        Some(labels) => labels,
        None => Value::Array(Vec::new()),
    }
}

fn poll_payload(project: Value, object_attributes: Map<String, Value>) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert(
        "user_username".to_owned(),
        Value::String(POLLED_ACTOR.to_owned()),
    );
    payload.insert("project".to_owned(), project);
    payload.insert(
        "object_attributes".to_owned(),
        Value::Object(object_attributes),
    );
    payload
}

fn merge_request_project(host: &Value, project_id: Value, project_path: &Value) -> Value {
    let mut project_payload = Map::new();
    project_payload.insert("id".to_owned(), project_id);
    project_payload.insert("path_with_namespace".to_owned(), project_path.clone());
    project_payload.insert(
        "web_url".to_owned(),
        Value::String(format!(
            "https://{}/{}",
            js_string_value(host),
            js_string_value(project_path)
        )),
    );
    Value::Object(project_payload)
}

pub fn listed_merge_request_event(project: &Value, merge_request: &Value) -> Value {
    let iid = js_number(merge_request.get("id"));
    let host = get_or_null(project, "host");
    let project_id = get_or_null(project, "projectId");
    let project_path = get_or_null(project, "projectPath");
    let created_at = get_or_null(merge_request, "createdAt");
    let delivery_id = format!(
        "poll:merge-request:{}:{}:{}:{}",
        js_string_value(&host),
        js_string_value(&project_id),
        js_string_value(&iid),
        js_string_value(&created_at)
    );
    let object_attributes = merge_request_attributes(merge_request, iid);
    let project = merge_request_project(&host, project_id, &project_path);
    let payload = poll_payload(project, object_attributes);
    let mut event = Map::new();
    event.insert(
        "event".to_owned(),
        Value::String("Merge Request Hook".to_owned()),
    );
    event.insert("deliveryId".to_owned(), Value::String(delivery_id));
    event.insert("instanceHost".to_owned(), host);
    event.insert("payload".to_owned(), Value::Object(payload));
    Value::Object(event)
}

pub fn listed_issue_event(issue: &Value) -> Option<Value> {
    let source_id = match issue
        .get("sourceId")
        .filter(|value| !value.is_null())
        .and_then(Value::as_str)
    {
        Some(source_id) => source_id,
        None => "",
    };
    let source = decode_source_id(source_id)?;
    let host = source.host.as_deref().filter(|host| !host.is_empty())?;
    let project_id = positive_id(&Value::String(source.project_id))?;
    let iid = positive_id(issue.get("id")?)?;
    let project_path = issue
        .get("source")
        .filter(|value| js_truthy(value))
        .cloned()
        .or_else(|| source.project_path.map(Value::String))?;
    let mut object_attributes = Map::new();
    object_attributes.insert("iid".to_owned(), Value::Number(Number::from(iid)));
    object_attributes.insert("action".to_owned(), Value::String("open".to_owned()));
    object_attributes.insert("state".to_owned(), Value::String("opened".to_owned()));
    copy_if_present(issue, "title", &mut object_attributes);
    copy_if_present(issue, "url", &mut object_attributes);
    copy_if_present_as(issue, "createdAt", "created_at", &mut object_attributes);
    copy_if_present_as(issue, "updatedAt", "updated_at", &mut object_attributes);
    if issue.get("authorUsername").is_some_and(js_truthy) {
        object_attributes.insert(
            "author".to_owned(),
            username_object(issue.get("authorUsername")),
        );
    }
    object_attributes.insert("labels".to_owned(), labels_or_empty(issue));

    let mut project_payload = Map::new();
    let web_url = format!("https://{host}/{}", js_string_value(&project_path));
    project_payload.insert("id".to_owned(), Value::Number(Number::from(project_id)));
    project_payload.insert("path_with_namespace".to_owned(), project_path);
    project_payload.insert("web_url".to_owned(), Value::String(web_url));
    let mut payload = Map::new();
    payload.insert(
        "user_username".to_owned(),
        Value::String(POLLED_ACTOR.to_owned()),
    );
    payload.insert("project".to_owned(), Value::Object(project_payload));
    payload.insert(
        "object_attributes".to_owned(),
        Value::Object(object_attributes),
    );

    let mut event = Map::new();
    event.insert("event".to_owned(), Value::String("Issue Hook".to_owned()));
    event.insert(
        "deliveryId".to_owned(),
        Value::String(format!(
            "poll:issue:{host}:{project_id}:{iid}:{}",
            js_string_value(&get_or_null(issue, "createdAt"))
        )),
    );
    event.insert("instanceHost".to_owned(), Value::String(host.to_owned()));
    event.insert("payload".to_owned(), Value::Object(payload));
    Some(Value::Object(event))
}

pub fn listed_merge_request_events(project: &Value, merge_request: &Value) -> Vec<Value> {
    let opened = listed_merge_request_event(project, merge_request);
    let has_new_head = merge_request.get("headSha").is_some_and(js_truthy)
        && merge_request.get("updatedAt") != merge_request.get("createdAt");
    if !has_new_head {
        return vec![opened];
    }
    let mut updated = opened.clone();
    let host = get_or_null(project, "host");
    let project_id = get_or_null(project, "projectId");
    let iid = get_or_null(merge_request, "id");
    let updated_at = get_or_null(merge_request, "updatedAt");
    let head_sha = get_or_null(merge_request, "headSha");
    if let Some(object) = updated.as_object_mut() {
        object.insert(
            "deliveryId".to_owned(),
            Value::String(format!(
                "poll:merge-request-head:{}:{}:{}:{}:{}",
                js_string_value(&host),
                js_string_value(&project_id),
                js_string_value(&iid),
                js_string_value(&updated_at),
                js_string_value(&head_sha)
            )),
        );
        if let Some(attributes) = object
            .get_mut("payload")
            .and_then(Value::as_object_mut)
            .and_then(|payload| payload.get_mut("object_attributes"))
            .and_then(Value::as_object_mut)
        {
            attributes.insert("action".to_owned(), Value::String("update".to_owned()));
            attributes.insert(
                "last_commit".to_owned(),
                Value::Object(Map::from_iter([("id".to_owned(), head_sha)])),
            );
        }
    }
    vec![opened, updated]
}

fn copy_if_present(source: &Value, field: &str, target: &mut Map<String, Value>) {
    copy_if_present_as(source, field, field, target);
}

fn copy_if_present_as(
    source: &Value,
    source_field: &str,
    target_field: &str,
    target: &mut Map<String, Value>,
) {
    if let Some(value) = source.get(source_field) {
        target.insert(target_field.to_owned(), value.clone());
    }
}

fn username_object(username: Option<&Value>) -> Value {
    let mut object = Map::new();
    if let Some(username) = username {
        object.insert("username".to_owned(), username.clone());
    }
    Value::Object(object)
}

fn usernames(values: Option<&Value>) -> Value {
    let entries = match values
        .filter(|value| !value.is_null())
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .map(|username| username_object(Some(username)))
                .collect()
        }) {
        Some(entries) => entries,
        None => Vec::new(),
    };
    Value::Array(entries)
}

fn get_or_null(value: &Value, field: &str) -> Value {
    match value.get(field).cloned() {
        Some(value) => value,
        None => Value::Null,
    }
}

use crate::domain::js_text::js_truthy;

fn js_string(value: &Value) -> Option<String> {
    if let Value::Number(value) = value {
        let number = value.as_f64()?;
        if !number.is_finite() {
            return None;
        }
        return Some(ryu_js::Buffer::new().format(number).to_owned());
    }
    let mut output = String::new();
    write_js_string(value, &mut output);
    Some(output)
}

fn write_js_string(value: &Value, output: &mut String) {
    enum Part<'a> {
        Value(&'a Value),
        Comma,
    }

    let mut parts = vec![Part::Value(value)];
    while let Some(part) = parts.pop() {
        match part {
            Part::Comma => output.push(','),
            Part::Value(Value::String(value)) => output.push_str(value),
            Part::Value(Value::Number(value)) => {
                if let Some(number) = value.as_f64().filter(|number| number.is_finite()) {
                    output.push_str(ryu_js::Buffer::new().format(number));
                }
            }
            Part::Value(Value::Bool(value)) => {
                output.push_str(if *value { "true" } else { "false" });
            }
            Part::Value(Value::Null) => {}
            Part::Value(Value::Array(values)) => {
                for (index, value) in values.iter().enumerate().rev() {
                    parts.push(Part::Value(value));
                    if index > 0 {
                        parts.push(Part::Comma);
                    }
                }
            }
            Part::Value(Value::Object(_)) => output.push_str("[object Object]"),
        }
    }
}

fn js_string_value(value: &Value) -> String {
    match js_string(value) {
        Some(value) => value,
        None => String::new(),
    }
}

fn js_number(value: Option<&Value>) -> Value {
    let Some(value) = value else {
        return Value::Null;
    };
    let number = match value {
        Value::Null => 0.0,
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Number(value) => match value.as_f64() {
            Some(number) => number,
            None => return Value::Null,
        },
        Value::String(value) if value.trim().is_empty() => 0.0,
        Value::String(value) => match value.trim().parse::<f64>() {
            Ok(number) => number,
            Err(_) => return Value::Null,
        },
        Value::Array(values) if values.is_empty() => 0.0,
        Value::Array(values) if values.len() == 1 => {
            let text = match values.first().and_then(js_string) {
                Some(text) => text,
                None => String::new(),
            };
            if text.trim().is_empty() {
                0.0
            } else if let Ok(number) = text.trim().parse::<f64>() {
                number
            } else {
                return Value::Null;
            }
        }
        Value::Array(_) | Value::Object(_) => return Value::Null,
    };
    if !number.is_finite() {
        return Value::Null;
    }
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        return match i64::try_from(number) {
            Ok(number) => Value::from(number),
            Err(_) => Value::Null,
        };
    }
    match Number::from_f64(number) {
        Some(number) => Value::Number(number),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn whole_numbers_serialize_without_fraction() {
        assert_eq!(js_number(Some(&json!("7"))).to_string(), "7");
        assert_eq!(js_number(Some(&json!(7.0))).to_string(), "7");
    }

    #[test]
    fn positive_id_requires_canonical_safe_positive_decimal() {
        assert_eq!(positive_id(&json!("73")), Some(73));
        assert_eq!(positive_id(&json!(73)), Some(73));
        assert_eq!(positive_id(&json!("0")), None);
        assert_eq!(positive_id(&json!("073")), None);
        assert_eq!(positive_id(&json!("9007199254740992")), None);
        assert_eq!(positive_id(&json!("7e1")), None);
        assert_eq!(positive_id(&Value::Null), None);
    }

    #[test]
    fn issue_projection_uses_issue_source_path_and_omits_falsy_author() {
        let source_id =
            crate::contracts::gitlab_reference::encode_canonical_source_id("gitlab.example", "17");
        let issue = json!({
            "sourceId": source_id,
            "source": "group/repo",
            "id": "9",
            "title": "Bug",
            "url": "https://gitlab.example/group/repo/-/issues/9",
            "createdAt": "2025-01-01T00:00:00Z",
            "updatedAt": "2025-01-02T00:00:00Z",
            "labels": null
        });
        let event = listed_issue_event(&issue);
        assert_eq!(
            event
                .as_ref()
                .and_then(|event| event["deliveryId"].as_str()),
            Some("poll:issue:gitlab.example:17:9:2025-01-01T00:00:00Z")
        );
        assert_eq!(
            event
                .as_ref()
                .map(|event| &event["payload"]["project"]["web_url"]),
            Some(&json!("https://gitlab.example/group/repo"))
        );
        assert_eq!(
            event
                .as_ref()
                .map(|event| &event["payload"]["object_attributes"]["created_at"]),
            Some(&json!("2025-01-01T00:00:00Z"))
        );
        assert_eq!(
            event
                .as_ref()
                .map(|event| &event["payload"]["object_attributes"]["updated_at"]),
            Some(&json!("2025-01-02T00:00:00Z"))
        );
        assert_eq!(
            event
                .as_ref()
                .map(|event| &event["payload"]["project"]["path_with_namespace"]),
            Some(&json!("group/repo"))
        );
        assert!(event.as_ref().is_some_and(|event| {
            event["payload"]["object_attributes"]
                .get("author")
                .is_none()
        }));
        assert_eq!(
            event
                .as_ref()
                .map(|event| &event["payload"]["object_attributes"]["labels"]),
            Some(&json!([]))
        );
    }

    #[test]
    fn issue_projection_skips_older_source_without_host_and_invalid_ids() {
        let older_source = crate::contracts::gitlab_reference::encode_source_id(&json!({
            "connectionId": "connection",
            "projectId": "17",
            "projectPath": "group/repo"
        }))
        .ok();
        let issue = json!({"sourceId": older_source, "id": "1"});
        assert_eq!(listed_issue_event(&issue), None);
        let canonical =
            crate::contracts::gitlab_reference::encode_canonical_source_id("gitlab.example", "17");
        assert_eq!(
            listed_issue_event(&json!({"sourceId": canonical, "id": "01"})),
            None
        );
    }

    #[test]
    fn merge_request_projection_orders_open_before_new_head_update() {
        let project =
            json!({"host":"gitlab.example", "projectId":"17", "projectPath":"group/repo"});
        let merge_request = json!({
            "id": 4,
            "title": "Change",
            "url": "https://gitlab.example/group/repo/-/merge_requests/4",
            "createdAt": "created",
            "updatedAt": "updated",
            "headBranch": "feature",
            "baseBranch": "main",
            "draft": false,
            "author": "alice",
            "assignees": ["bob"],
            "requestedReviewers": ["carol", "dave"],
            "labels": ["ready"],
            "headSha": "abc123"
        });
        let events = listed_merge_request_events(&project, &merge_request);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0]["deliveryId"],
            "poll:merge-request:gitlab.example:17:4:created"
        );
        assert_eq!(events[0]["payload"]["object_attributes"]["action"], "open");
        assert_eq!(
            events[0]["payload"]["object_attributes"]["created_at"],
            "created"
        );
        assert_eq!(
            events[0]["payload"]["object_attributes"]["updated_at"],
            "updated"
        );
        assert_eq!(
            events[0]["payload"]["object_attributes"]["author"],
            json!({"username":"alice"})
        );
        assert_eq!(
            events[0]["payload"]["object_attributes"]["source_branch"],
            "feature"
        );
        assert_eq!(
            events[0]["payload"]["project"]["web_url"],
            "https://gitlab.example/group/repo"
        );
        assert_eq!(
            events[0]["payload"]["object_attributes"]["assignees"],
            json!([{"username":"bob"}])
        );
        assert_eq!(
            events[0]["payload"]["object_attributes"]["reviewers"],
            json!([{"username":"carol"}, {"username":"dave"}])
        );
        assert_eq!(
            events[1]["deliveryId"],
            "poll:merge-request-head:gitlab.example:17:4:updated:abc123"
        );
        assert_eq!(
            events[1]["payload"]["object_attributes"]["action"],
            "update"
        );
        assert_eq!(
            events[1]["payload"]["object_attributes"]["last_commit"],
            json!({"id":"abc123"})
        );
    }

    #[test]
    fn merge_request_without_changed_head_has_only_open_event() {
        let project =
            json!({"host":"gitlab.example", "projectId":"17", "projectPath":"group/repo"});
        let merge_request =
            json!({"id":"4", "createdAt":"same", "updatedAt":"same", "headSha":"abc"});
        assert_eq!(
            listed_merge_request_events(&project, &merge_request).len(),
            1
        );
        let no_sha = json!({"id":"4", "createdAt":"old", "updatedAt":"new"});
        assert_eq!(listed_merge_request_events(&project, &no_sha).len(), 1);
    }
}
