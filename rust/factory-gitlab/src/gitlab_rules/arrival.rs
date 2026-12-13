use super::issue_update::{label_names, nonempty_field, usernames};
use super::{event_name, keys::route_source_keys, non_empty_str};
use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Map, Value, json};

pub fn untrusted_arrival(
    parsed: &ParsedGitLabWebhook,
    host: &str,
    username: &str,
    identity: &str,
) -> Option<Value> {
    let payload = &parsed.payload;
    let project = &payload["project"];
    let id = project["id"].as_number()?;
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
    let user_id = payload["user"]["id"]
        .as_u64()
        .or_else(|| payload["user_id"].as_u64());
    let author = non_empty_str(attrs["author"].get("username")).or_else(|| {
        user_id
            .filter(|id| *id != 0 && attrs["author_id"] == *id)
            .map(|_| username)
    });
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
    }
    Some(json!({
        "type":"upsertLinkedWorkItem", "idempotencyKey":format!("{identity}:{suffix}-intake"),
        "board":"work","stage":"intake","source":source,"sourceKey":key,"title":title,"url":url,"metadata":metadata
    }))
}

#[test]
fn replays_uncredentialed_gitlab_intake() -> Result<(), serde_json::Error> {
    #[derive(serde::Deserialize)]
    struct Case {
        event: String,
        payload: Value,
        identity: String,
        decision: Value,
    }
    let cases: [Case; 2] =
        serde_json::from_str(include_str!("../../tests/fixtures/untrusted_arrivals.json"))?;
    for case in cases {
        let parsed = ParsedGitLabWebhook {
            event: case.event,
            delivery_id: case.identity.trim_start_matches("gitlab:99:").to_owned(),
            instance_host: None,
            payload: case.payload,
        };
        assert_eq!(
            untrusted_arrival(&parsed, "gitlab.example", "alice", &case.identity),
            Some(case.decision)
        );
    }
    Ok(())
}
