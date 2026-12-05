//! Pure projections used by GitLab merge-request reconciliation.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/merge-request-reconciler.js`
//! (`reconciledOutcome`, `identityForItem`, `projectPathFromUrl`, and
//! `terminalEvent`, lines 21–86). This module does not connect to GitLab,
//! mutate subscriptions, or dispatch events.

use serde_json::{Map, Number, Value};

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const MISSING_CANONICAL_METADATA: &str =
    "GitLab merge-request work item is missing canonical reconciliation metadata.";

/// The GitLab identity used to synthesize a reconciliation webhook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileIdentity {
    pub project_id: u64,
    pub merge_request_iid: u64,
    pub host: String,
}

/// Returns the already-recorded terminal provider outcome, when metadata
/// describes a closed merge request with an explicit boolean merged flag.
pub fn reconciled_outcome(metadata: &Value) -> Option<&'static str> {
    let fields = metadata.as_object()?;
    if fields.get("state")?.as_str()? != "closed" {
        return None;
    }
    match fields.get("merged")? {
        Value::Bool(true) => Some("merged"),
        Value::Bool(false) => Some("closed"),
        _ => None,
    }
}

/// Derives identity only when the encoded external ID is valid and any valid
/// reconciliation metadata agrees with it. Invalid optional metadata is ignored,
/// matching the source's metadata readers.
pub fn identity_for_item(item: &Value) -> Option<ReconcileIdentity> {
    let external_id = item
        .get("externalSource")
        .and_then(Value::as_object)
        .and_then(|source| source.get("externalId"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let reference = crate::gitlab_reference::decode_merge_request_reference(external_id)?;
    let metadata = item
        .get("workItem")
        .and_then(Value::as_object)
        .and_then(|work_item| work_item.get("metadata"))
        .and_then(Value::as_object);

    let host = crate::gitlab_reference::normalize_gitlab_host(&reference.host);
    if let Some(metadata) = metadata
        && (positive_safe_integer(metadata.get("gitlabProjectId"))
            .is_some_and(|value| value != reference.project_id)
            || positive_safe_integer(metadata.get("gitlabMergeRequestIid"))
                .is_some_and(|value| value != reference.merge_request_iid)
            || nonempty_string(metadata.get("gitlabHost"))
                .is_some_and(|value| crate::gitlab_reference::normalize_gitlab_host(value) != host))
    {
        return None;
    }

    Some(ReconcileIdentity {
        project_id: reference.project_id,
        merge_request_iid: reference.merge_request_iid,
        host,
    })
}

/// Extracts and URI-decodes the namespace path from a canonical MR URL.
/// Query and fragment components do not participate, as with `URL.pathname`.
pub fn project_path_from_url(url: &str, host: &str, merge_request_iid: u64) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if crate::gitlab_url::host(&parsed).to_lowercase() != host.to_lowercase() {
        return None;
    }
    let suffix = format!("/-/merge_requests/{merge_request_iid}");
    let project_path = parsed
        .path()
        .strip_suffix(&suffix)?
        .get(1..)
        .unwrap_or_default();
    decode_uri_component(project_path)
}

/// Builds the terminal webhook payload without performing delivery or storage I/O.
pub fn terminal_event(
    item: &Value,
    pull_request: &Value,
    identity: &ReconcileIdentity,
) -> Result<Value, TerminalEventError> {
    let project_path = item
        .get("externalSource")
        .and_then(Value::as_object)
        .and_then(|source| source.get("url"))
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .and_then(|url| project_path_from_url(url, &identity.host, identity.merge_request_iid))
        .filter(|path| !path.is_empty())
        .ok_or(TerminalEventError::MissingCanonicalMetadata)?;

    let merged = pull_request.get("merged").is_some_and(js_truthy);
    let action = if merged { "merge" } else { "close" };
    let username = pull_request
        .get("author")
        .and_then(Value::as_str)
        .map(|author| author.trim_matches(crate::js_whitespace))
        .filter(|author| !author.is_empty())
        .unwrap_or("factory-reconciler");
    let mut project = Map::new();
    project.insert(
        "id".to_owned(),
        Value::Number(Number::from(identity.project_id)),
    );
    project.insert(
        "path_with_namespace".to_owned(),
        Value::String(project_path.clone()),
    );
    project.insert(
        "web_url".to_owned(),
        Value::String(format!("https://{}/{project_path}", identity.host)),
    );

    let mut attributes = Map::new();
    attributes.insert(
        "iid".to_owned(),
        Value::Number(Number::from(identity.merge_request_iid)),
    );
    attributes.insert("action".to_owned(), Value::String(action.to_owned()));
    attributes.insert(
        "state".to_owned(),
        Value::String(if merged { "merged" } else { "closed" }.to_owned()),
    );
    for key in ["title", "url", "created_at", "updated_at", "draft"] {
        if let Some(value) = pull_request.get(match key {
            "created_at" => "createdAt",
            "updated_at" => "updatedAt",
            other => other,
        }) {
            attributes.insert(key.to_owned(), value.clone());
        }
    }
    for (output_key, input_key) in [
        ("source_branch", "headBranch"),
        ("target_branch", "baseBranch"),
    ] {
        if let Some(value) = pull_request.get(input_key) {
            attributes.insert(output_key.to_owned(), value.clone());
        }
    }
    attributes.insert("author".to_owned(), username_object(username));
    attributes.insert(
        "assignees".to_owned(),
        username_array(pull_request.get("assignees"), "assignees")?,
    );
    attributes.insert(
        "reviewers".to_owned(),
        username_array(pull_request.get("requestedReviewers"), "requestedReviewers")?,
    );
    attributes.insert(
        "labels".to_owned(),
        pull_request
            .get("labels")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    );

    let mut user = Map::new();
    user.insert("username".to_owned(), Value::String(username.to_owned()));
    let mut payload = Map::new();
    payload.insert(
        "user_username".to_owned(),
        Value::String(username.to_owned()),
    );
    payload.insert("user".to_owned(), Value::Object(user));
    payload.insert("project".to_owned(), Value::Object(project));
    payload.insert("object_attributes".to_owned(), Value::Object(attributes));

    let mut event = Map::new();
    event.insert(
        "event".to_owned(),
        Value::String("Merge Request Hook".to_owned()),
    );
    event.insert(
        "deliveryId".to_owned(),
        Value::String(format!(
            "reconcile:merge-request:{}:{}:{}:{}:{}",
            crate::gitlab_reference::normalize_gitlab_host(&identity.host),
            identity.project_id,
            identity.merge_request_iid,
            match pull_request.get("updatedAt") {
                None => "undefined".to_owned(),
                Some(Value::String(timestamp)) => timestamp.clone(),
                Some(timestamp) => timestamp.to_string(),
            },
            action
        )),
    );
    event.insert(
        "instanceHost".to_owned(),
        Value::String(identity.host.clone()),
    );
    event.insert("payload".to_owned(), Value::Object(payload));
    Ok(Value::Object(event))
}

/// Failure to construct the terminal event from the provided GitLab work item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEventError {
    MissingCanonicalMetadata,
    InvalidUserList(&'static str),
}

impl std::fmt::Display for TerminalEventError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingCanonicalMetadata => formatter.write_str(MISSING_CANONICAL_METADATA),
            Self::InvalidUserList(name) => write!(
                formatter,
                "(pullRequest.{name} ?? []).map is not a function"
            ),
        }
    }
}

impl std::error::Error for TerminalEventError {}

fn positive_safe_integer(value: Option<&Value>) -> Option<u64> {
    let number = value?.as_number()?.as_f64()?;
    if !number.is_finite() || number <= 0.0 || number.fract() != 0.0 || number > MAX_SAFE_INTEGER {
        return None;
    }
    Some(number as u64)
}

fn nonempty_string(value: Option<&Value>) -> Option<&str> {
    value?.as_str().filter(|text| !text.is_empty())
}

fn username_object(username: &str) -> Value {
    let mut object = Map::new();
    object.insert("username".to_owned(), Value::String(username.to_owned()));
    Value::Object(object)
}

fn username_array(
    values: Option<&Value>,
    field: &'static str,
) -> Result<Value, TerminalEventError> {
    match values.filter(|value| !value.is_null()) {
        Some(Value::Array(values)) => Ok(Value::Array(
            values
                .iter()
                .map(|username| {
                    Value::Object(Map::from_iter([("username".to_owned(), username.clone())]))
                })
                .collect(),
        )),
        Some(_) => Err(TerminalEventError::InvalidUserList(field)),
        None => Ok(Value::Array(Vec::new())),
    }
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(boolean) => *boolean,
        Value::Number(number) => number
            .as_f64()
            .is_some_and(|number| number != 0.0 && !number.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes.get(cursor) == Some(&b'%') {
            let high = hex_value(*bytes.get(cursor.checked_add(1)?)?)?;
            let low = hex_value(*bytes.get(cursor.checked_add(2)?)?)?;
            decoded.push((high << 4) | low);
            cursor = cursor.checked_add(3)?;
        } else {
            decoded.push(*bytes.get(cursor)?);
            cursor = cursor.checked_add(1)?;
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ReconcileIdentity, TerminalEventError, identity_for_item, project_path_from_url,
        reconciled_outcome, terminal_event,
    };
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::{Value, json};

    fn encoded_reference() -> String {
        let payload = json!({ "version": 1, "host": "GitLab.Example", "projectId": 42, "mergeRequestIid": 7 });
        format!("gitlab-pr:{}", URL_SAFE_NO_PAD.encode(payload.to_string()))
    }

    #[test]
    fn outcome_requires_closed_state_and_boolean_merge_flag() {
        assert_eq!(
            reconciled_outcome(&json!({"state":"closed","merged":true})),
            Some("merged")
        );
        assert_eq!(
            reconciled_outcome(&json!({"state":"closed","merged":false})),
            Some("closed")
        );
        assert_eq!(
            reconciled_outcome(&json!({"state":"opened","merged":true})),
            None
        );
        assert_eq!(
            reconciled_outcome(&json!({"state":"closed","merged":"true"})),
            None
        );
        assert_eq!(reconciled_outcome(&Value::Null), None);
    }

    #[test]
    fn identity_ignores_invalid_optional_metadata_but_rejects_valid_conflicts() {
        let external_id = encoded_reference();
        let base = json!({"externalSource":{"externalId":external_id},"workItem":{"metadata":{}}});
        let identity = identity_for_item(&base);
        assert_eq!(
            identity,
            Some(ReconcileIdentity {
                project_id: 42,
                merge_request_iid: 7,
                host: "gitlab.example".to_owned(),
            })
        );
        let conflicting = json!({
            "externalSource":{"externalId":encoded_reference()},
            "workItem":{"metadata":{"gitlabProjectId":43}}
        });
        assert_eq!(identity_for_item(&conflicting), None);
        let ignored = json!({
            "externalSource":{"externalId":encoded_reference()},
            "workItem":{"metadata":{"gitlabProjectId":0,"gitlabHost":""}}
        });
        assert!(identity_for_item(&ignored).is_some());
        let whitespace = json!({
            "externalSource":{"externalId":encoded_reference()},
            "workItem":{"metadata":{"gitlabHost":" "}}
        });
        assert_eq!(identity_for_item(&whitespace), None);
    }

    #[test]
    fn project_path_matches_host_and_suffix_then_decodes_namespace() {
        assert_eq!(
            project_path_from_url(
                "https://GITLAB.EXAMPLE/group%2Fsub/project/-/merge_requests/7?x=1",
                "gitlab.example",
                7
            ),
            Some("group/sub/project".to_owned())
        );
        assert_eq!(
            project_path_from_url(
                "https://gitlab.example/group/project/-/merge_requests/8",
                "gitlab.example",
                7
            ),
            None
        );
        assert_eq!(
            project_path_from_url(
                "https://other.example/group/project/-/merge_requests/7",
                "gitlab.example",
                7
            ),
            None
        );
        assert_eq!(
            project_path_from_url(
                "https://gitlab.example/group%2/project/-/merge_requests/7",
                "gitlab.example",
                7
            ),
            None
        );
    }

    #[test]
    fn terminal_event_projects_closed_and_merged_outcomes_and_defaults() {
        let item = json!({"externalSource":{"url":"https://gitlab.example/group/project/-/merge_requests/7"}});
        let identity = ReconcileIdentity {
            project_id: 42,
            merge_request_iid: 7,
            host: "gitlab.example".to_owned(),
        };
        let merged = terminal_event(
            &item,
            &json!({
                "merged":true,"author":"  alice ","title":"Title","url":"https://gitlab.example/mr/7",
                "createdAt":"created","updatedAt":"updated","headBranch":"feature","baseBranch":"main",
                "draft":false,"assignees":["bob"],"requestedReviewers":["carol"],"labels":["bug"]
            }),
            &identity,
        );
        assert_eq!(
            merged
                .as_ref()
                .ok()
                .and_then(|event| event.pointer("/payload/object_attributes/action")),
            Some(&json!("merge"))
        );
        assert_eq!(
            merged
                .as_ref()
                .ok()
                .and_then(|event| event.pointer("/payload/object_attributes/state")),
            Some(&json!("merged"))
        );
        assert_eq!(
            merged
                .as_ref()
                .ok()
                .and_then(|event| event.pointer("/payload/user_username")),
            Some(&json!("alice"))
        );
        let closed = terminal_event(
            &item,
            &json!({"merged":false,"author":"  ","updatedAt":"t"}),
            &identity,
        );
        assert_eq!(
            closed
                .as_ref()
                .ok()
                .and_then(|event| event.pointer("/payload/object_attributes/action")),
            Some(&json!("close"))
        );
        assert_eq!(
            closed
                .as_ref()
                .ok()
                .and_then(|event| event.pointer("/payload/object_attributes/author/username")),
            Some(&json!("factory-reconciler"))
        );
        assert_eq!(
            closed
                .as_ref()
                .ok()
                .and_then(|event| event.pointer("/payload/object_attributes/labels")),
            Some(&json!([]))
        );
    }

    #[test]
    fn terminal_event_rejects_unrecognized_or_noncanonical_url() {
        let identity = ReconcileIdentity {
            project_id: 42,
            merge_request_iid: 7,
            host: "gitlab.example".to_owned(),
        };
        let missing_url = json!({"externalSource":{"url":"https://gitlab.example/group/project"}});
        assert_eq!(
            terminal_event(&missing_url, &json!({"merged":false}), &identity),
            Err(TerminalEventError::MissingCanonicalMetadata)
        );
    }
}
