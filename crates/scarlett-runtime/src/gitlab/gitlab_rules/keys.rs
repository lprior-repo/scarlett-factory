use crate::integration_core::Failure;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use scarlett_core::contracts::gitlab_reference::encode_issue_reference;
use scarlett_core::contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Number, Value, json};

pub fn route_source_keys(
    host: &str,
    project_id: &Number,
    parsed: &ParsedGitLabWebhook,
) -> Result<(Option<String>, Option<String>), Failure> {
    let attributes = parsed.payload.get("object_attributes");
    let (issue, merge_request) = if parsed.event == "Note Hook" {
        (
            parsed.payload.get("issue"),
            parsed.payload.get("merge_request"),
        )
    } else {
        (attributes, attributes)
    };

    let issue_key = match nonzero_number(issue.and_then(|issue| issue.get("iid"))) {
        Some(iid) => Some(
            encode_issue_reference(&json!({
                "host": host,
                "projectId": project_id.to_string(),
                "issueIid": iid,
            }))
            .map_err(|error| Failure(format!("GitLab issue reference: {error:?}")))?,
        ),
        None => None,
    };
    let merge_request_key = nonzero_number(merge_request.and_then(|mr| mr.get("iid")))
        .map(|iid| merge_request_source_key(host, project_id, &iid));
    Ok((issue_key, merge_request_key))
}

pub fn merge_request_source_key(host: &str, project_id: &Number, iid: &Value) -> String {
    let payload = json!({
        "version": 1,
        "host": host,
        "projectId": project_id,
        "mergeRequestIid": iid,
    });
    format!("gitlab-pr:{}", URL_SAFE_NO_PAD.encode(payload.to_string()))
}

fn nonzero_number(value: Option<&Value>) -> Option<Value> {
    let value = value?;
    let number = value.as_number()?;
    (number.as_f64() != Some(0.0)).then(|| value.clone())
}
