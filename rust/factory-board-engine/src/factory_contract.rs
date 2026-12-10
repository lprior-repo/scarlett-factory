//! Factory contract helpers imported by the board semantics port.

use serde_json::{Map, Value};

/// The `source` a card carries when it is its own pull or merge request.
const PULL_REQUEST_SOURCES: [&str; 2] = ["github-pr", "gitlab-pr"];

/// Whether a card is its own pull or merge request: an outside contributor's PR filed on its own
/// card, or a PR card filed before PRs attached to their issue's card. An issue card with an
/// attached PR is not one; see `has_pull_request`.
pub fn is_pull_request_card(item: &Value) -> bool {
    item.get("source")
        .and_then(Value::as_str)
        .map(|source| PULL_REQUEST_SOURCES.contains(&source))
        .unwrap_or(false)
}

/// A source row's external id without the type/workspace scope storage prefixes it with.
pub fn source_external_id(source: &Value) -> String {
    let source_type = source
        .get("sourceType")
        .and_then(Value::as_str)
        .unwrap_or("");
    let workspace_id = source
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let external_id = source
        .get("externalId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let prefix = if workspace_id.is_empty() {
        format!("{source_type}:")
    } else {
        format!("{source_type}:{workspace_id}:")
    };
    if external_id.starts_with(&prefix) {
        external_id[prefix.len()..].to_string()
    } else {
        external_id.to_string()
    }
}

/// Map a stored item's provenance onto the source vocabulary branch naming reads.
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
        Some("jira") => "jira-issue".to_string(),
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

/// The last twelve alphanumerics of a work item id.
pub fn item_suffix(id: &str) -> String {
    let normalized = id
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>();
    if normalized.len() > 12 {
        normalized[normalized.len() - 12..].to_string()
    } else {
        normalized
    }
}

/// The provider number a GitHub card carries.
fn branch_number(metadata: Option<&Map<String, Value>>, key: &str) -> Option<i64> {
    let value = metadata
        .and_then(|m| m.get(key))
        .or_else(|| metadata.and_then(|m| m.get("number")));
    value
        .and_then(Value::as_f64)
        .filter(|n| n.fract() == 0.0 && *n > 0.0)
        .map(|n| n as i64)
}

/// The git branch an item's runs and sessions share.
pub fn work_item_branch(item: &Value) -> String {
    let source = item.get("source").and_then(Value::as_str);
    let id = item.get("id").and_then(Value::as_str).unwrap_or("");
    let metadata_map = item
        .get("workItem")
        .and_then(|wi| wi.get("metadata"))
        .and_then(Value::as_object);

    if let Some(number) = source
        .filter(|s| *s == "github-issue")
        .and_then(|_| branch_number(metadata_map, "githubIssueNumber"))
    {
        let suffix = item_suffix(id);
        if !suffix.is_empty() {
            return format!("factory/issue-{number}-{suffix}");
        }
        return format!("factory/issue-{number}");
    }
    if let Some(number) = source
        .filter(|s| *s == "github-pr")
        .and_then(|_| branch_number(metadata_map, "githubPullRequestNumber"))
    {
        let suffix = item_suffix(id);
        if !suffix.is_empty() {
            return format!("factory/pr-{number}-{suffix}");
        }
        return format!("factory/pr-{number}");
    }
    if let Some(identifier) = source.filter(|s| *s == "linear-issue").and_then(|_| {
        metadata_map
            .and_then(|m| m.get("identifier"))
            .and_then(Value::as_str)
    }) {
        let identifier = identifier.trim().to_lowercase();
        if !identifier.is_empty() {
            return format!("factory/linear-{identifier}");
        }
    }
    if let Some(identifier) = source.filter(|s| *s == "jira-issue").and_then(|_| {
        metadata_map
            .and_then(|m| m.get("identifier"))
            .and_then(Value::as_str)
    }) {
        let identifier = identifier.trim().to_lowercase();
        if !identifier.is_empty() {
            return format!("factory/jira-{identifier}");
        }
    }
    if let Some(identifier) = source
        .filter(|s| *s == "incidentio-follow-up")
        .and_then(|_| {
            metadata_map
                .and_then(|m| m.get("identifier"))
                .and_then(Value::as_str)
        })
    {
        let identifier = identifier.trim().to_lowercase();
        if !identifier.is_empty() {
            return format!("factory/incidentio-{identifier}");
        }
    }
    if let Some(number) = source
        .filter(|s| *s == "gitlab-pr")
        .and_then(|_| branch_number(metadata_map, "gitlabMergeRequestIid"))
    {
        let suffix = item_suffix(id);
        if !suffix.is_empty() {
            return format!("factory/gitlab-mr-{number}-{suffix}");
        }
    }
    if let Some(number) = source
        .filter(|s| *s == "gitlab-issue")
        .and_then(|_| branch_number(metadata_map, "gitlabIssueIid"))
    {
        return format!("factory/gitlab-issue-{number}");
    }
    if let Some(identifier) = source
        .filter(|s| *s == "vanta-vulnerability")
        .and_then(|_| {
            metadata_map
                .and_then(|m| m.get("identifier"))
                .and_then(Value::as_str)
        })
    {
        let identifier = identifier.trim().to_lowercase();
        if !identifier.is_empty() {
            return format!("factory/vanta-{identifier}");
        }
    }
    if let Some(identifier) = source.filter(|s| *s == "detail-finding").and_then(|_| {
        metadata_map
            .and_then(|m| m.get("identifier"))
            .and_then(Value::as_str)
    }) {
        let identifier = identifier.trim().to_lowercase();
        if !identifier.is_empty() {
            return format!("factory/detail-{identifier}");
        }
    }
    // Fall back to id-derived branch
    let suffix = item_suffix(id);
    format!("factory/{suffix}")
}

/// Whether a card carries a pull or merge request: its own, or one attached to its issue.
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

/// The `externalSource` a card carries for a provider source kind (`externalSourceForWorkItem`).
/// Unknown kinds are manual cards.
pub fn external_source_for_work_item(source: &str, source_key: &str, url: Option<&str>) -> Value {
    let (integration_id, kind) = match source {
        "github-pr" => ("github", "pull-request"),
        "github-issue" => ("github", "issue"),
        "gitlab-pr" => ("gitlab", "pull-request"),
        "gitlab-issue" => ("gitlab", "issue"),
        "linear-issue" => ("linear", "issue"),
        "jira-issue" => ("jira", "issue"),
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
