use serde_json::{Map, Value};

pub use crate::contracts::factory_contract_events::is_pull_request_card;

pub fn source_external_id(source: &Value) -> String {
    let source_type = match source.get("sourceType").and_then(Value::as_str) {
        Some(value) => value,
        None => "",
    };
    let workspace_id = match source.get("workspaceId").and_then(Value::as_str) {
        Some(value) => value,
        None => "",
    };
    let external_id = match source.get("externalId").and_then(Value::as_str) {
        Some(value) => value,
        None => "",
    };
    let prefix = if workspace_id.is_empty() {
        format!("{source_type}:")
    } else {
        format!("{source_type}:{workspace_id}:")
    };
    if external_id.starts_with(&prefix) {
        match external_id.get(prefix.len()..) {
            Some(rest) => rest.to_string(),
            None => external_id.to_string(),
        }
    } else {
        external_id.to_string()
    }
}

pub fn work_item_branch_source(external_source: Option<&Value>) -> String {
    let source = match external_source {
        Some(s) => s,
        None => return "manual".to_string(),
    };
    let integration_id = source.get("integrationId").and_then(Value::as_str);
    let source_type = source.get("type").and_then(Value::as_str);

    match integration_id {
        Some("linear") => "linear-issue".to_string(),
        Some("gitlab") => {
            if source_type == Some("pull-request") {
                "gitlab-pr".to_string()
            } else {
                "gitlab-issue".to_string()
            }
        }
        Some("incidentio") => "incidentio-follow-up".to_string(),
        Some("vanta") => "vanta-vulnerability".to_string(),
        Some("detail") => "detail-finding".to_string(),
        Some("github") => {
            if source_type == Some("dependabot-alert") {
                "github-dependabot-alert".to_string()
            } else if source_type == Some("pull-request") {
                "github-pr".to_string()
            } else {
                "github-issue".to_string()
            }
        }
        _ => "manual".to_string(),
    }
}

pub fn item_suffix(id: &str) -> String {
    let normalized = id
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>();
    if normalized.len() > 12 {
        let start = normalized.len() - 12;
        if let Some(tail) = normalized.get(start..) {
            return tail.to_string();
        }
    }
    normalized
}

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn branch_number(metadata: Option<&Map<String, Value>>, key: &str) -> Option<i64> {
    let value = metadata
        .and_then(|m| m.get(key))
        .or_else(|| metadata.and_then(|m| m.get("number")));
    value
        .and_then(Value::as_f64)
        .filter(|n| n.fract() == 0.0 && *n > 0.0 && *n <= MAX_SAFE_INTEGER)
        .map(|n| n as i64)
}

fn trimmed_identifier(metadata: Option<&Map<String, Value>>) -> Option<String> {
    let identifier = metadata
        .and_then(|m| m.get("identifier"))
        .and_then(Value::as_str)?
        .trim()
        .to_lowercase();
    (!identifier.is_empty()).then_some(identifier)
}

pub fn work_item_branch(item: &Value) -> String {
    let source = item.get("source").and_then(Value::as_str);
    let id = match item.get("id").and_then(Value::as_str) {
        Some(value) => value,
        None => "",
    };
    let metadata_map = item
        .get("workItem")
        .and_then(|wi| wi.get("metadata"))
        .and_then(Value::as_object);
    let suffix = item_suffix(id);
    let identifier = trimmed_identifier(metadata_map);
    let branch = match source {
        Some("github-issue") => branch_number(metadata_map, "githubIssueNumber").map(|number| {
            if suffix.is_empty() {
                format!("factory/issue-{number}")
            } else {
                format!("factory/issue-{number}-{suffix}")
            }
        }),
        Some("github-pr") => branch_number(metadata_map, "githubPullRequestNumber").map(|number| {
            if suffix.is_empty() {
                format!("factory/pr-{number}")
            } else {
                format!("factory/pr-{number}-{suffix}")
            }
        }),
        Some("linear-issue") => identifier.map(|id| format!("factory/linear-{id}")),
        Some("incidentio-follow-up") => identifier.map(|id| format!("factory/incidentio-{id}")),
        Some("gitlab-pr") => branch_number(metadata_map, "gitlabMergeRequestIid")
            .filter(|_| !suffix.is_empty())
            .map(|number| format!("factory/gitlab-mr-{number}-{suffix}")),
        Some("gitlab-issue") => branch_number(metadata_map, "gitlabIssueIid")
            .map(|number| format!("factory/gitlab-issue-{number}")),
        Some("vanta-vulnerability") => identifier.map(|id| format!("factory/vanta-{id}")),
        Some("detail-finding") => identifier.map(|id| format!("factory/detail-{id}")),
        _ => None,
    };
    match branch {
        Some(branch) => branch,
        None => format!("factory/{suffix}"),
    }
}

pub fn has_pull_request(item: &Value) -> bool {
    let is_pr_card = is_pull_request_card(item);
    if is_pr_card {
        return true;
    }
    let sources = item
        .get("workItem")
        .and_then(|wi| wi.get("sources"))
        .and_then(Value::as_array);
    if let Some(sources) = sources {
        for source in sources {
            let source_type = source.get("sourceType").and_then(Value::as_str);
            if source_type == Some("pull-request") {
                return true;
            }
        }
    }
    false
}

pub fn external_source_for_work_item(source: &str, source_key: &str, url: Option<&str>) -> Value {
    let (integration_id, kind) = match source {
        "github-pr" => ("github", "pull-request"),
        "github-issue" => ("github", "issue"),
        "gitlab-pr" => ("gitlab", "pull-request"),
        "gitlab-issue" => ("gitlab", "issue"),
        "linear-issue" => ("linear", "issue"),
        "incidentio-follow-up" => ("incidentio", "issue"),
        "github-dependabot-alert" => ("github", "dependabot-alert"),
        "vanta-vulnerability" => ("vanta", "vulnerability"),
        "detail-finding" => ("detail", "finding"),
        _ => ("factory", "manual"),
    };
    let mut external = Map::new();
    external.insert("integrationId".to_owned(), Value::from(integration_id));
    external.insert("type".to_owned(), Value::from(kind));
    external.insert("externalId".to_owned(), Value::from(source_key));
    if let Some(url) = url.filter(|url| !url.is_empty()) {
        external.insert("url".to_owned(), Value::from(url));
    }
    Value::Object(external)
}
