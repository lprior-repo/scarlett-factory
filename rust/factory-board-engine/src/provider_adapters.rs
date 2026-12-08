#![allow(clippy::collapsible_if)]
#![allow(clippy::manual_map)]
#![allow(clippy::redundant_else)]
#![allow(clippy::needless_borrow)]
#![allow(clippy::redundant_closure)]
//! Per-provider adapters (`work-items/providers/*.ts`): normalize a work item's
//! key, state, author, and repository from its source and card metadata.

use serde_json::{Map, Value};

fn string_value(value: Option<&Value>) -> Option<String> {
    if let Some(s) = value?.as_str() {
        if !s.is_empty() {
            return Some(s.to_owned());
        }
    }
    None
}

fn source_type(source: Option<&Value>) -> String {
    source
        .and_then(|s| s.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| {
                if let Value::Object(obj) = v {
                    obj.get("name").and_then(Value::as_str).map(String::from)
                } else if let Some(s) = v.as_str() {
                    Some(s.to_owned())
                } else {
                    None
                }
            })
            .collect(),
        _ => vec![],
    }
}

fn issue_key_prefix(key: Option<&str>) -> Option<String> {
    key.and_then(|k| {
        let parts: Vec<&str> = k.split('-').collect();
        if parts.len() == 2
            && parts[0]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
        {
            Some(parts[0].to_owned())
        } else {
            None
        }
    })
}

fn merged_state(metadata: Option<&Map<String, Value>>) -> Option<String> {
    if metadata
        .and_then(|m| m.get("merged"))
        .is_some_and(|v| v.as_bool() == Some(true))
    {
        return Some("merged".to_owned());
    }
    metadata
        .and_then(|m| m.get("state"))
        .and_then(Value::as_str)
        .map(String::from)
}

pub struct NormalizedSource {
    pub provider: String,
    pub integration_id: Option<String>,
    pub source_type: String,
    pub url: Option<String>,
    pub key: Option<String>,
    pub state: Option<String>,
    pub labels: Vec<String>,
    pub author: Option<String>,
    pub metadata: Option<Map<String, Value>>,
}

pub trait ProviderAdapter {
    fn provider(&self) -> &str;

    fn key(
        &self,
        source_type: &str,
        url: Option<&str>,
        integration_id: Option<&str>,
        external_id: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Option<String>;

    fn state(&self, metadata: Option<&Map<String, Value>>) -> Option<String>;

    fn author(&self, metadata: Option<&Map<String, Value>>) -> Option<String>;

    fn repository(
        &self,
        key: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Option<String>;

    fn to_source(
        &self,
        source: &Value,
        url: Option<&str>,
        integration_id: Option<&str>,
        external_id: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> NormalizedSource {
        eprintln!("DEBUG to_source called for {}", self.provider());
        let source_type = source_type(Some(source));
        NormalizedSource {
            provider: self.provider().to_owned(),
            integration_id: integration_id.map(String::from),
            source_type: source_type.clone(),
            url: url.map(String::from),
            key: self.key(&source_type, url, integration_id, external_id, metadata),
            state: self.state(metadata),
            labels: string_list(metadata.and_then(|m| m.get("labels"))),
            author: self.author(metadata),
            metadata: None,
        }
    }
}

pub struct GithubAdapter;

impl ProviderAdapter for GithubAdapter {
    fn provider(&self) -> &str {
        "github"
    }

    fn key(
        &self,
        _source_type: &str,
        url: Option<&str>,
        _integration_id: Option<&str>,
        _external_id: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        if let Some(url) = url {
            if url.starts_with("https://github.com/") {
                let rest = url.trim_start_matches("https://github.com/");
                let parts: Vec<&str> = rest.split('/').collect();
                if parts.len() >= 4 && (parts[2] == "issues" || parts[2] == "pull") {
                    return Some(format!("{}/{}#{}", parts[0], parts[1], parts[3]));
                }
            }
        }
        let number_key = if metadata
            .and_then(|m| m.get("githubPullRequestNumber"))
            .is_some()
        {
            "githubPullRequestNumber"
        } else {
            "githubIssueNumber"
        };
        metadata
            .and_then(|m| m.get(number_key))
            .or_else(|| metadata.and_then(|m| m.get("number")))
            .and_then(Value::as_f64)
            .map(|n| format!("#{:.0}", n))
    }

    fn state(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        merged_state(metadata)
    }

    fn author(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(
            metadata
                .and_then(|m| m.get("author"))
                .or_else(|| metadata.and_then(|m| m.get("creator"))),
        )
    }

    fn repository(
        &self,
        key: Option<&str>,
        _metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        key.and_then(|k| {
            if k.contains("#") {
                let repo = k.split('#').next()?;
                if repo.is_empty() {
                    None
                } else {
                    Some(repo.to_owned())
                }
            } else {
                None
            }
        })
    }
}

pub struct GitlabAdapter;

impl ProviderAdapter for GitlabAdapter {
    fn provider(&self) -> &str {
        "gitlab"
    }

    fn key(
        &self,
        source_type: &str,
        url: Option<&str>,
        _integration_id: Option<&str>,
        _external_id: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        if source_type == "pull-request" {
            if let Some(url) = url {
                // Parse URL: https://host/project/-/merge_requests/N
                if let Some(after_host) = url
                    .strip_prefix("https://")
                    .or_else(|| url.strip_prefix("http://"))
                {
                    let parts: Vec<&str> = after_host.split('/').collect();
                    let mut i = 1;
                    while i < parts.len()
                        && parts[i] != "-/merge_requests"
                        && parts[i] != "merge_requests"
                    {
                        i += 1;
                    }
                    if i < parts.len() - 1 {
                        let project = parts[1..i]
                            .iter()
                            .copied()
                            .filter(|p| !p.is_empty() && *p != "-")
                            .collect::<Vec<_>>()
                            .join("/");
                        if parts[i + 1].parse::<u64>().is_ok() {
                            let result = format!("{}!{}", project, parts[i + 1]);
                            return Some(result);
                        }
                    }
                }
            }
            return metadata
                .and_then(|m| m.get("gitlabMergeRequestIid"))
                .and_then(Value::as_f64)
                .map(|n| format!("!{:.0}", n));
        }
        if let Some(identifier) = string_value(metadata.and_then(|m| m.get("identifier"))) {
            return Some(identifier);
        }
        if let Some(url) = url {
            // Parse URL: https://host/project/-/issues/N
            if let Some(after_host) = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))
            {
                let parts: Vec<&str> = after_host.split('/').collect();
                let mut i = 1;
                while i < parts.len()
                    && parts[i] != "-/issues"
                    && parts[i] != "issues"
                    && parts[i] != "-/work_items"
                    && parts[i] != "work_items"
                {
                    i += 1;
                }
                if i < parts.len() - 1 {
                    let project = parts[1..i]
                        .iter()
                        .copied()
                        .filter(|p| !p.is_empty() && *p != "-")
                        .collect::<Vec<_>>()
                        .join("/");
                    if parts[i + 1].parse::<u64>().is_ok() {
                        return Some(format!("{}#{}", project, parts[i + 1]));
                    }
                }
            }
        }
        metadata
            .and_then(|m| m.get("gitlabIssueIid"))
            .and_then(Value::as_f64)
            .map(|n| format!("#{:.0}", n))
    }

    fn state(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        merged_state(metadata)
    }

    fn author(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(
            metadata
                .and_then(|m| m.get("author"))
                .or_else(|| metadata.and_then(|m| m.get("creator"))),
        )
    }

    fn repository(
        &self,
        key: Option<&str>,
        _metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        key.and_then(|k| {
            if k.contains("#") || k.contains("!") {
                let project = if k.contains("#") {
                    k.split('#').next()?
                } else {
                    k.split('!').next()?
                };
                if project.is_empty() {
                    None
                } else {
                    Some(project.to_owned())
                }
            } else {
                None
            }
        })
    }
}

pub struct JiraAdapter;

impl ProviderAdapter for JiraAdapter {
    fn provider(&self) -> &str {
        "jira"
    }

    fn key(
        &self,
        _source_type: &str,
        _url: Option<&str>,
        _integration_id: Option<&str>,
        _external_id: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        string_value(
            metadata
                .and_then(|m| m.get("identifier"))
                .or_else(|| metadata.and_then(|m| m.get("key"))),
        )
    }

    fn state(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(metadata.and_then(|m| m.get("state")))
    }

    fn author(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(
            metadata
                .and_then(|m| m.get("author"))
                .or_else(|| metadata.and_then(|m| m.get("creator"))),
        )
    }

    fn repository(
        &self,
        key: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        string_value(metadata.and_then(|m| m.get("project")))
            .filter(|s| !s.is_empty())
            .or_else(|| issue_key_prefix(key))
    }
}

pub struct LinearAdapter;

impl ProviderAdapter for LinearAdapter {
    fn provider(&self) -> &str {
        "linear"
    }

    fn key(
        &self,
        _source_type: &str,
        _url: Option<&str>,
        _integration_id: Option<&str>,
        _external_id: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        string_value(metadata.and_then(|m| m.get("identifier")))
    }

    fn state(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(
            metadata
                .and_then(|m| m.get("linearState"))
                .or_else(|| metadata.and_then(|m| m.get("state"))),
        )
    }

    fn author(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(
            metadata
                .and_then(|m| m.get("author"))
                .or_else(|| metadata.and_then(|m| m.get("creator")))
                .or_else(|| metadata.and_then(|m| m.get("linearCreator"))),
        )
    }

    fn repository(
        &self,
        key: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        string_value(metadata.and_then(|m| m.get("linearTeam")))
            .or_else(|| string_value(metadata.and_then(|m| m.get("teamKey"))))
            .or_else(|| issue_key_prefix(key))
    }
}

pub fn adapter_for(provider: &str, source_type: &str) -> Box<dyn ProviderAdapter> {
    if source_type == "slack-thread" {
        return Box::new(SlackAdapter);
    }
    match provider {
        "github" => Box::new(GithubAdapter),
        "gitlab" => Box::new(GitlabAdapter),
        "jira" => Box::new(JiraAdapter),
        "linear" => Box::new(LinearAdapter),
        "slack" => Box::new(SlackAdapter),
        "incidentio" => Box::new(IncidentioAdapter),
        _ => Box::new(CustomAdapter),
    }
}

/// Slack threads have no key or state.
pub struct SlackAdapter;

impl ProviderAdapter for SlackAdapter {
    fn provider(&self) -> &str {
        "slack"
    }

    fn key(
        &self,
        _source_type: &str,
        _url: Option<&str>,
        _integration_id: Option<&str>,
        _external_id: Option<&str>,
        _metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        eprintln!("DEBUG Slack key called");
        None
    }

    fn state(&self, _metadata: Option<&Map<String, Value>>) -> Option<String> {
        None
    }

    fn author(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(
            metadata
                .and_then(|m| m.get("author"))
                .or_else(|| metadata.and_then(|m| m.get("creator"))),
        )
    }

    fn repository(
        &self,
        _key: Option<&str>,
        _metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        None
    }
}

/// Custom adapter for unknown providers.
pub struct CustomAdapter;

impl ProviderAdapter for CustomAdapter {
    fn provider(&self) -> &str {
        "custom"
    }

    fn key(
        &self,
        _source_type: &str,
        _url: Option<&str>,
        _integration_id: Option<&str>,
        _external_id: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        string_value(metadata.and_then(|m| m.get("identifier")))
    }

    fn state(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(metadata.and_then(|m| m.get("state")))
    }

    fn author(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(
            metadata
                .and_then(|m| m.get("author"))
                .or_else(|| metadata.and_then(|m| m.get("creator"))),
        )
    }

    fn repository(
        &self,
        _key: Option<&str>,
        _metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        None
    }
}

/// incident.io issues (`INC-7`).
pub struct IncidentioAdapter;

impl ProviderAdapter for IncidentioAdapter {
    fn provider(&self) -> &str {
        "incidentio"
    }

    fn key(
        &self,
        _source_type: &str,
        _url: Option<&str>,
        _integration_id: Option<&str>,
        _external_id: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        string_value(metadata.and_then(|m| m.get("identifier")))
    }

    fn state(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(
            metadata
                .and_then(|m| m.get("incidentioState"))
                .or_else(|| metadata.and_then(|m| m.get("state"))),
        )
    }

    fn author(&self, metadata: Option<&Map<String, Value>>) -> Option<String> {
        string_value(
            metadata
                .and_then(|m| m.get("author"))
                .or_else(|| metadata.and_then(|m| m.get("creator"))),
        )
    }

    fn repository(
        &self,
        _key: Option<&str>,
        _metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        None
    }
}
