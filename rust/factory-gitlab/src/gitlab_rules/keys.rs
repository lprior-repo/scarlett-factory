//! Port of the issue and merge-request source keys in `rules.js` (`mergeRequestSourceKey`,
//! `encodeIssueReference`) for one delivery.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use factory_integration_core::Failure;
use mastra_contracts::gitlab_reference::encode_issue_reference;
use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Number, Value, json};

/// The issue key and merge-request key a delivery refers to, when it names one.
/// `issue` and `merge_request` come from the webhook body; a note carries them under their own
/// keys, other events in `object_attributes`.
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

/// `mergeRequestSourceKey`: `gitlab-pr:` plus the base64url JSON of the merge request identity.
pub fn merge_request_source_key(host: &str, project_id: &Number, iid: &Value) -> String {
    let payload = json!({
        "version": 1,
        "host": host,
        "projectId": project_id,
        "mergeRequestIid": iid,
    });
    format!("gitlab-pr:{}", URL_SAFE_NO_PAD.encode(payload.to_string()))
}

/// A JSON number that is not zero. JavaScript treats `0` as absent.
fn nonzero_number(value: Option<&Value>) -> Option<Value> {
    let value = value?;
    let number = value.as_number()?;
    (number.as_f64() != Some(0.0)).then(|| value.clone())
}
