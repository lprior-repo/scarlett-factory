//! Pure GitLab issue identity and close-event projections.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/issue-reconciler.js`
//! (`identityForItem` and `closedIssueEvent`, 19–72).

use serde_json::{Value, json};

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const MISSING_METADATA: &str =
    "GitLab issue work item is missing canonical reconciliation metadata.";

/// The canonical issue identity recovered from a work item's external reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueIdentity {
    pub project_id: u64,
    pub issue_iid: u64,
    pub host: String,
}

/// Issue fields consumed while constructing the effect-free webhook event.
#[derive(Debug, Clone, PartialEq)]
pub struct ClosedIssue<'a> {
    pub source: Option<&'a str>,
    pub author_username: Option<&'a str>,
    pub title: &'a str,
    pub url: &'a str,
    pub created_at: &'a str,
    pub updated_at: &'a str,
    pub assignees: Option<&'a [String]>,
    pub labels: Value,
}

/// Recovers a GitLab identity, rejecting contradictory or malformed metadata.
///
/// Missing/invalid metadata does not prevent recovery: when any metadata value
/// is not a valid positive value, it is ignored just as in the source helper.
pub fn identity_for_item(item: &Value) -> Option<IssueIdentity> {
    let external = item.get("externalSource")?;
    let reference = crate::gitlab_reference::decode_issue_reference(
        external.get("externalId")?.as_str().unwrap_or_default(),
    )?;
    let project_id = reference.source.project_id.parse::<u64>().ok()?;
    if project_id == 0 || project_id as f64 > MAX_SAFE_INTEGER {
        return None;
    }
    let url = url::Url::parse(external.get("url")?.as_str()?).ok()?;
    let url_host = crate::gitlab_url::host(&url);
    let host = normalize_host(reference.source.host.as_deref().unwrap_or(url_host));
    if host.is_empty() || host != normalize_host(url_host) {
        return None;
    }
    let metadata = item
        .get("workItem")
        .and_then(|work_item| work_item.get("metadata"));
    if valid_metadata_number(metadata.and_then(|value| value.get("gitlabProjectId")))
        .is_some_and(|value| value != project_id)
        || valid_metadata_number(metadata.and_then(|value| value.get("gitlabIssueIid")))
            .is_some_and(|value| value != reference.issue_iid)
        || valid_metadata_string(metadata.and_then(|value| value.get("gitlabHost")))
            .is_some_and(|value| normalize_host(value) != host)
    {
        return None;
    }
    Some(IssueIdentity {
        project_id,
        issue_iid: reference.issue_iid,
        host,
    })
}

/// Constructs the closed issue-hook payload without performing I/O or dispatch.
pub fn closed_issue_event(
    issue: &ClosedIssue<'_>,
    identity: &IssueIdentity,
) -> Result<Value, &'static str> {
    let project_path = issue
        .source
        .map(|path| path.trim_matches(crate::js_whitespace))
        .filter(|path| !path.is_empty())
        .ok_or(MISSING_METADATA)?;
    let username = issue
        .author_username
        .map(|name| name.trim_matches(crate::js_whitespace))
        .filter(|name| !name.is_empty())
        .map_or("factory-reconciler", |name| name);
    let assignees = issue
        .assignees
        .map_or(&[][..], |values| values)
        .iter()
        .map(|username| json!({"username": username}))
        .collect::<Vec<_>>();
    Ok(json!({
        "event": "Issue Hook",
        "deliveryId": format!("reconcile:issue:{}:{}:{}:{}:closed", normalize_host(&identity.host), identity.project_id, identity.issue_iid, issue.updated_at),
        "instanceHost": identity.host,
        "payload": {
            "user_username": username,
            "user": {"username": username},
            "project": {
                "id": identity.project_id,
                "path_with_namespace": project_path,
                "web_url": format!("https://{}/{project_path}", identity.host)
            },
            "object_attributes": {
                "iid": identity.issue_iid,
                "title": issue.title,
                "url": issue.url,
                "state": "closed",
                "action": "close",
                "created_at": issue.created_at,
                "updated_at": issue.updated_at,
                "author": {"username": username},
                "assignees": assignees,
                "labels": issue.labels
            }
        }
    }))
}

fn valid_metadata_number(value: Option<&Value>) -> Option<u64> {
    let number = value?.as_f64()?;
    if number <= 0.0 || number.fract() != 0.0 || number > MAX_SAFE_INTEGER {
        return None;
    }
    number.to_string().parse::<u64>().ok()
}

fn valid_metadata_string(value: Option<&Value>) -> Option<&str> {
    value?.as_str().filter(|value| !value.is_empty())
}

use crate::gitlab_subscription_key::normalize_subscription_host as normalize_host;
#[cfg(test)]
mod tests {
    use super::{ClosedIssue, IssueIdentity, closed_issue_event, identity_for_item};
    use serde_json::{Value, json};

    fn issue_item(metadata: Value, host: &str) -> Value {
        let encoded = crate::gitlab_reference::encode_issue_reference(&json!({
            "host": host, "projectId": "42", "issueIid": 7
        }));
        let Ok(external_id) = encoded else {
            return json!({});
        };
        json!({
            "externalSource": {"externalId": external_id, "url": format!("https://{host}/group/project/-/issues/7")},
            "workItem": {"metadata": metadata}
        })
    }

    #[test]
    fn identity_recovers_from_missing_or_malformed_metadata_and_uses_reference_host_fallback() {
        let missing = issue_item(Value::Null, "GitLab.Example.");
        assert_eq!(
            identity_for_item(&missing),
            Some(IssueIdentity {
                project_id: 42,
                issue_iid: 7,
                host: "gitlab.example".to_owned()
            })
        );
        let malformed = issue_item(
            json!({"gitlabProjectId": "42", "gitlabIssueIid": 0, "gitlabHost": 9}),
            "gitlab.example",
        );
        assert_eq!(
            identity_for_item(&malformed).map(|identity| identity.project_id),
            Some(42)
        );
    }

    #[test]
    fn identity_falls_back_to_external_url_when_reference_host_is_absent() {
        let encoded = crate::gitlab_reference::encode_issue_reference(&json!({
            "connectionId": "legacy", "projectPath": "group/project",
            "projectId": "42", "issueIid": 7
        }));
        let Ok(external_id) = encoded else {
            return;
        };
        let item = json!({
            "externalSource": {
                "externalId": external_id,
                "url": "https://GitLab.Example./group/project/-/issues/7"
            },
            "workItem": {"metadata": {}}
        });
        assert_eq!(
            identity_for_item(&item),
            Some(IssueIdentity {
                project_id: 42,
                issue_iid: 7,
                host: "gitlab.example".to_owned()
            })
        );
    }

    #[test]
    fn identity_rejects_valid_but_contradictory_metadata_and_host_mismatch() {
        let conflict = issue_item(json!({"gitlabProjectId": 43}), "gitlab.example");
        assert_eq!(identity_for_item(&conflict), None);
        let encoded = crate::gitlab_reference::encode_issue_reference(&json!({
            "host": "other.example", "projectId": 42, "issueIid": 7
        }));
        let Ok(reference) = encoded else {
            return;
        };
        let mismatch = json!({
            "externalSource": {"externalId": reference, "url": "https://gitlab.example/group/project"},
            "workItem": {"metadata": {}}
        });
        assert_eq!(identity_for_item(&mismatch), None);
    }

    #[test]
    fn closed_event_is_a_pure_complete_projection_with_fallback_author() {
        let identity = IssueIdentity {
            project_id: 42,
            issue_iid: 7,
            host: "GitLab.Example".to_owned(),
        };
        let issue = ClosedIssue {
            source: Some(" group/project "),
            author_username: Some("  "),
            title: "A bug",
            url: "https://gitlab.example/group/project/-/issues/7",
            created_at: "created",
            updated_at: "updated",
            assignees: Some(&["alice".to_owned(), "bob".to_owned()]),
            labels: json!([{"title": "bug"}]),
        };
        assert_eq!(
            closed_issue_event(&issue, &identity),
            Ok(json!({
                "event": "Issue Hook", "deliveryId": "reconcile:issue:gitlab.example:42:7:updated:closed",
                "instanceHost": "GitLab.Example",
                "payload": {
                    "user_username": "factory-reconciler", "user": {"username": "factory-reconciler"},
                    "project": {"id": 42, "path_with_namespace": "group/project", "web_url": "https://GitLab.Example/group/project"},
                    "object_attributes": {
                        "iid": 7, "title": "A bug", "url": "https://gitlab.example/group/project/-/issues/7",
                        "state": "closed", "action": "close", "created_at": "created", "updated_at": "updated",
                        "author": {"username": "factory-reconciler"}, "assignees": [{"username": "alice"}, {"username": "bob"}],
                        "labels": [{"title": "bug"}]
                    }
                }
            }))
        );
        assert_eq!(
            closed_issue_event(
                &ClosedIssue {
                    source: None,
                    ..issue
                },
                &identity
            ),
            Err(super::MISSING_METADATA)
        );
    }
}
