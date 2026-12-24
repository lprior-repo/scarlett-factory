use super::issue_update::{label_names, nonempty_field, usernames};
use super::{event_name, keys::route_source_keys, non_empty_str};
use crate::js_date::parse_js_date;
use scarlett_core::contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Map, Value, json};

pub fn embedded_author<'a>(payload: &'a Value, username: &'a str) -> Option<&'a str> {
    let attrs = &payload["object_attributes"];
    let user_id = payload["user"]["id"]
        .as_u64()
        .or_else(|| payload["user_id"].as_u64());
    non_empty_str(attrs["author"].get("username")).or_else(|| {
        user_id
            .filter(|id| *id != 0 && attrs["author_id"] == *id)
            .map(|_| username)
    })
}

/// The head commit of a merge request payload, lowercased, and when it was
/// reported in epoch milliseconds.
pub fn merge_request_head(attrs: &Value) -> Option<(String, Option<i64>)> {
    let commit = &attrs["last_commit"];
    let sha = commit["id"].as_str().filter(|sha| {
        matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
    })?;
    let at = [&attrs["updated_at"], &commit["timestamp"]]
        .into_iter()
        .find_map(|value| value.as_str().and_then(parse_js_date));
    Some((sha.to_lowercase(), at))
}

pub fn untrusted_arrival(
    parsed: &ParsedGitLabWebhook,
    host: &str,
    username: &str,
    identity: &str,
) -> Option<Value> {
    if host.is_empty() || username.is_empty() {
        return None;
    }
    let payload = &parsed.payload;
    let project = &payload["project"];
    let id = project["id"]
        .as_number()
        .filter(|n| n.as_u64().is_some_and(|n| n > 0))?;
    let path = non_empty_str(project.get("path_with_namespace"))?;
    let attrs = &payload["object_attributes"];
    let iid = attrs["iid"].as_u64()?;
    let (issue, mr) = route_source_keys(host, id, parsed).ok()?;
    let (source, key, suffix, resource) = match event_name(parsed)? {
        "issueOpened" | "issueReopened" => ("gitlab-issue", issue?, "issue", "issues"),
        "mergeRequestOpened" => ("gitlab-pr", mr?, "merge-request", "merge_requests"),
        _ => return None,
    };
    let title = non_empty_str(attrs.get("title"))?;
    let url = nonempty_field(attrs, "url")
        .or_else(|| nonempty_field(attrs, "web_url"))
        .unwrap_or_else(|| format!("https://{host}/{path}/-/{resource}/{iid}"));
    let list = |key: &str| {
        payload
            .get(key)
            .filter(|v| !v.is_null())
            .or_else(|| attrs.get(key))
    };
    let labels = attrs
        .get("labels")
        .filter(|v| !v.is_null())
        .or_else(|| payload.get("labels"));
    let colors: Map<_, _> = labels
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|label| {
            Some((
                nonempty_field(label, "title").or_else(|| nonempty_field(label, "name"))?,
                Value::String(nonempty_field(label, "color")?),
            ))
        })
        .collect();
    let mut metadata = json!({
        "gitlabHost":host, "gitlabProjectId":id, "authorTrusted":false,"autoStartCandidate":false,
        "assignees": usernames(list("assignees")), "labels":label_names(labels),"labelColors":colors
    });
    if let Some(created) = non_empty_str(attrs.get("created_at")) {
        metadata["sourceCreatedAt"] = json!(created);
    }
    let author = embedded_author(payload, username);
    if source == "gitlab-issue" {
        metadata["author"] = json!(author.unwrap_or(username));
        metadata["gitlabIssueIid"] = json!(iid);
        metadata["identifier"] = json!(format!("{path}#{iid}"));
    } else {
        if let Some(author) = author {
            metadata["author"] = json!(author);
        }
        metadata["gitlabMergeRequestIid"] = json!(iid);
        metadata["factoryAuthored"] = json!(false);
        metadata["merged"] = json!(attrs["state"] == "merged");
        metadata["state"] = json!(
            if matches!(attrs["state"].as_str(), Some("closed" | "merged")) {
                "closed"
            } else {
                "open"
            }
        );
        metadata["draft"] = json!(
            attrs["draft"]
                .as_bool()
                .or_else(|| attrs["work_in_progress"].as_bool())
                .unwrap_or(false)
        );
        metadata["requestedReviewers"] = json!(usernames(list("reviewers")));
        metadata["headBranch"] = json!(attrs["source_branch"].as_str().unwrap_or_default());
        metadata["baseBranch"] = json!(attrs["target_branch"].as_str().unwrap_or_default());
        if let Some((head, at)) = merge_request_head(attrs) {
            metadata["pullRequestHeadSha"] = json!(head);
            if let Some(at) = at {
                metadata["pullRequestHeadAt"] = json!(at);
            }
        }
    }
    Some(json!({
        "type":"upsertLinkedWorkItem", "idempotencyKey":format!("{identity}:{suffix}-intake"),
        "board":"work","stage":"intake","source":source,"sourceKey":key,"title":title,"url":url,"metadata":metadata
    }))
}

#[test]
fn rejects_invalid_project_ids_and_iids() {
    let base = json!({
        "project":{"id":99,"path_with_namespace":"group/project"},
        "object_attributes":{"action":"open","iid":7,"title":"Issue"}
    });
    for (path, field) in [("project", "id"), ("object_attributes", "iid")] {
        let mut payload = base.clone();
        assert!(
            payload[path]
                .as_object_mut()
                .is_some_and(|object| object.remove(field).is_some())
        );
        let parsed = ParsedGitLabWebhook {
            event: "Issue Hook".to_owned(),
            delivery_id: "delivery".to_owned(),
            instance_host: None,
            payload,
        };
        assert!(untrusted_arrival(&parsed, "gitlab.example", "alice", "identity").is_none());
    }
    for invalid in [Value::Null, json!("99"), json!(-1), json!(0)] {
        let mut payload = base.clone();
        payload["project"]["id"] = invalid;
        let parsed = ParsedGitLabWebhook {
            event: "Issue Hook".to_owned(),
            delivery_id: "delivery".to_owned(),
            instance_host: None,
            payload,
        };
        assert!(untrusted_arrival(&parsed, "gitlab.example", "alice", "identity").is_none());
    }
    for invalid in [Value::Null, json!("7"), json!(-1), json!(0)] {
        let mut payload = base.clone();
        payload["object_attributes"]["iid"] = invalid;
        let parsed = ParsedGitLabWebhook {
            event: "Issue Hook".to_owned(),
            delivery_id: "delivery".to_owned(),
            instance_host: None,
            payload,
        };
        assert!(untrusted_arrival(&parsed, "gitlab.example", "alice", "identity").is_none());
    }
}

#[test]
fn rejects_invalid_arrival_context_and_missing_title() {
    let payload = json!({
        "project":{"id":99,"path_with_namespace":"group/project"},
        "object_attributes":{"action":"open","iid":7,"title":"Issue"}
    });
    for (event, host, username, value) in [
        ("Push Hook", "gitlab.example", "alice", payload.clone()),
        ("Issue Hook", "", "alice", payload.clone()),
        ("Issue Hook", "gitlab.example", "", payload.clone()),
        (
            "Issue Hook",
            "gitlab.example",
            "alice",
            json!({
                "project":{"id":99,"path_with_namespace":"group/project"},
                "object_attributes":{"action":"open","iid":7}
            }),
        ),
    ] {
        let parsed = ParsedGitLabWebhook {
            event: event.to_owned(),
            delivery_id: "delivery".to_owned(),
            instance_host: None,
            payload: value,
        };
        assert!(untrusted_arrival(&parsed, host, username, "identity").is_none());
    }
}

#[test]
fn merge_request_records_head_from_last_commit() {
    let mr = |id: &str| {
        json!({
            "project": {"id": 99, "path_with_namespace": "group/project"},
            "object_attributes": {
                "action": "open", "iid": 7, "title": "MR",
                "source_branch": "feature", "target_branch": "main",
                "last_commit": {"id": id, "timestamp": "2026-12-23T00:00:00Z"}
            }
        })
    };
    for sha in [
        "a".repeat(40),
        "ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_owned(),
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
    ] {
        let parsed = ParsedGitLabWebhook {
            event: "Merge Request Hook".to_owned(),
            delivery_id: "d".to_owned(),
            instance_host: None,
            payload: mr(&sha),
        };
        let arrival =
            untrusted_arrival(&parsed, "gitlab.example", "alice", "identity").expect("arrival");
        assert_eq!(
            arrival["metadata"]["pullRequestHeadSha"],
            json!(sha.to_lowercase())
        );
        assert_eq!(
            arrival["metadata"]["pullRequestHeadAt"],
            json!(1_797_984_000_000_i64)
        );
        assert_eq!(arrival["metadata"]["baseBranch"], json!("main"));
    }
    for bad in ["", "short", &"z".repeat(40), &"g".repeat(64)] {
        let parsed = ParsedGitLabWebhook {
            event: "Merge Request Hook".to_owned(),
            delivery_id: "d".to_owned(),
            instance_host: None,
            payload: mr(bad),
        };
        let arrival = untrusted_arrival(&parsed, "gitlab.example", "alice", "identity").unwrap();
        assert!(arrival["metadata"].get("pullRequestHeadSha").is_none());
        assert!(arrival["metadata"].get("pullRequestHeadAt").is_none());
    }
}

#[test]
fn embedded_author_uses_matching_user_id_only() {
    let matching = json!({
        "user":{"id":42},
        "object_attributes":{"author_id":42}
    });
    let mismatching = json!({
        "user":{"id":43},
        "object_attributes":{"author_id":42}
    });
    assert_eq!(embedded_author(&matching, "alice"), Some("alice"));
    assert_eq!(embedded_author(&mismatching, "alice"), None);
}
