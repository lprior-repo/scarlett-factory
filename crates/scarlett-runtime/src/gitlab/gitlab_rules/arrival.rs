use super::issue_update::{label_names, nonempty_field, usernames};
use super::{event_name, keys::route_source_keys, non_empty_str};
use crate::js_date::parse_js_date;
use scarlett_core::contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Map, Number, Value, json};

pub fn embedded_author<'a>(payload: &'a Value, username: &'a str) -> Option<&'a str> {
    let attrs = payload.get("object_attributes");
    let user_id = payload
        .get("user")
        .and_then(|user| user.get("id"))
        .and_then(Value::as_u64)
        .or_else(|| payload.get("user_id").and_then(Value::as_u64));
    let author = attrs.and_then(|attrs| attrs.get("author"));
    non_empty_str(author.and_then(|author| author.get("username"))).or_else(|| {
        user_id
            .filter(|id| {
                *id != 0
                    && attrs
                        .and_then(|attrs| attrs.get("author_id"))
                        .and_then(Value::as_u64)
                        .is_some_and(|author_id| author_id == *id)
            })
            .map(|_| username)
    })
}

/// The head commit of a merge request payload, lowercased, and when it was
/// reported in epoch milliseconds.
pub fn merge_request_head(attrs: &Value) -> Option<(String, Option<i64>)> {
    let commit = attrs.get("last_commit")?;
    let sha = commit.get("id")?.as_str().filter(|sha| {
        matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
    })?;
    let at = [attrs.get("updated_at"), commit.get("timestamp")]
        .into_iter()
        .flatten()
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
    let project = payload.get("project")?;
    let id = project
        .get("id")?
        .as_number()
        .filter(|number| number.as_u64().is_some_and(|id| id > 0))?;
    let path = non_empty_str(project.get("path_with_namespace"))?;
    let attrs = payload.get("object_attributes")?;
    let iid = attrs.get("iid")?.as_u64()?;
    let (issue, merge_request) = match route_source_keys(host, id, parsed) {
        Ok(keys) => keys,
        Err(_) => return None,
    };
    let (source, key, suffix, resource) = match event_name(parsed)? {
        "issueOpened" | "issueReopened" => ("gitlab-issue", issue?, "issue", "issues"),
        "mergeRequestOpened" => (
            "gitlab-pr",
            merge_request?,
            "merge-request",
            "merge_requests",
        ),
        _ => return None,
    };
    let title = non_empty_str(attrs.get("title"))?;
    let url = match nonempty_field(attrs, "url").or_else(|| nonempty_field(attrs, "web_url")) {
        Some(url) => url,
        None => format!("https://{host}/{path}/-/{resource}/{iid}"),
    };
    let list = |key: &str| {
        payload
            .get(key)
            .filter(|value| !value.is_null())
            .or_else(|| attrs.get(key))
    };
    let labels = attrs
        .get("labels")
        .filter(|value| !value.is_null())
        .or_else(|| payload.get("labels"));
    let colors = label_colors(labels);
    let mut metadata = base_metadata(host, id, list("assignees"), labels, colors);
    if let Some(created) = non_empty_str(attrs.get("created_at")) {
        metadata.insert("sourceCreatedAt".to_owned(), json!(created));
    }
    let author = embedded_author(payload, username);
    if source == "gitlab-issue" {
        add_issue_metadata(&mut metadata, author, username, iid, path);
    } else {
        add_merge_request_metadata(&mut metadata, author, attrs, iid, list("reviewers"));
    }
    Some(json!({
        "type":"upsertLinkedWorkItem", "idempotencyKey":format!("{identity}:{suffix}-intake"),
        "board":"work","stage":"intake","source":source,"sourceKey":key,"title":title,"url":url,"metadata":metadata
    }))
}

fn label_colors(labels: Option<&Value>) -> Map<String, Value> {
    labels
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|label| {
            Some((
                nonempty_field(label, "title").or_else(|| nonempty_field(label, "name"))?,
                Value::String(nonempty_field(label, "color")?),
            ))
        })
        .collect()
}

fn base_metadata(
    host: &str,
    id: &Number,
    assignees: Option<&Value>,
    labels: Option<&Value>,
    colors: Map<String, Value>,
) -> Map<String, Value> {
    let mut metadata = Map::new();
    metadata.insert("gitlabHost".to_owned(), json!(host));
    metadata.insert("gitlabProjectId".to_owned(), json!(id));
    metadata.insert("authorTrusted".to_owned(), json!(false));
    metadata.insert("autoStartCandidate".to_owned(), json!(false));
    metadata.insert("assignees".to_owned(), json!(usernames(assignees)));
    metadata.insert("labels".to_owned(), json!(label_names(labels)));
    metadata.insert("labelColors".to_owned(), Value::Object(colors));
    metadata
}

fn add_issue_metadata(
    metadata: &mut Map<String, Value>,
    author: Option<&str>,
    username: &str,
    iid: u64,
    path: &str,
) {
    metadata.insert(
        "author".to_owned(),
        json!(match author {
            Some(author) => author,
            None => username,
        }),
    );
    metadata.insert("gitlabIssueIid".to_owned(), json!(iid));
    metadata.insert("identifier".to_owned(), json!(format!("{path}#{iid}")));
}

fn add_merge_request_metadata(
    metadata: &mut Map<String, Value>,
    author: Option<&str>,
    attrs: &Value,
    iid: u64,
    reviewers: Option<&Value>,
) {
    if let Some(author) = author {
        metadata.insert("author".to_owned(), json!(author));
    }
    metadata.insert("gitlabMergeRequestIid".to_owned(), json!(iid));
    metadata.insert("factoryAuthored".to_owned(), json!(false));
    let state = attrs.get("state");
    metadata.insert(
        "merged".to_owned(),
        json!(state.and_then(Value::as_str) == Some("merged")),
    );
    metadata.insert(
        "state".to_owned(),
        json!(match state.and_then(Value::as_str) {
            Some("closed" | "merged") => "closed",
            _ => "open",
        }),
    );
    let draft = match attrs.get("draft").and_then(Value::as_bool) {
        Some(draft) => draft,
        None => match attrs.get("work_in_progress").and_then(Value::as_bool) {
            Some(draft) => draft,
            None => false,
        },
    };
    metadata.insert("draft".to_owned(), json!(draft));
    metadata.insert("requestedReviewers".to_owned(), json!(usernames(reviewers)));
    metadata.insert(
        "headBranch".to_owned(),
        json!(match attrs.get("source_branch").and_then(Value::as_str) {
            Some(branch) => branch,
            None => "",
        }),
    );
    metadata.insert(
        "baseBranch".to_owned(),
        json!(match attrs.get("target_branch").and_then(Value::as_str) {
            Some(branch) => branch,
            None => "",
        }),
    );
    if let Some((head, at)) = merge_request_head(attrs) {
        metadata.insert("pullRequestHeadSha".to_owned(), json!(head));
        if let Some(at) = at {
            metadata.insert("pullRequestHeadAt".to_owned(), json!(at));
        }
    }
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
