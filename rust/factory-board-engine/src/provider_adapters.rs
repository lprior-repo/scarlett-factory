#![allow(clippy::collapsible_if)]
#![allow(clippy::manual_map)]
#![allow(clippy::redundant_else)]
#![allow(clippy::needless_borrow)]
#![allow(clippy::redundant_closure)]
//! Per-provider adapters (`work-items/providers/*.ts`): normalize a work item's
//! key, state, author, and repository from its source and card metadata.

use serde_json::{Map, Value};

fn string_value(value: Option<&Value>) -> Option<String> {
    value?.as_str().map(String::from)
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
        Some(Value::String(s)) => {
            if s.is_empty() {
                vec![]
            } else {
                vec![s.clone()]
            }
        }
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
        let source_type = source_type(Some(source));
        NormalizedSource {
            provider: self.provider().to_owned(),
            integration_id: integration_id.map(String::from),
            source_type,
            url: url.map(String::from),
            key: self.key("", url, integration_id, external_id, metadata),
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
                    return Some(format!("{}#{}", parts[0], parts[3]));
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
                Some(repo.to_owned())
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
                if url.contains("/-/merge_requests/") {
                    let parts: Vec<&str> = url.split("/-/").collect();
                    if parts.len() >= 2 {
                        let before = parts[0];
                        let after = parts[1];
                        let project = before
                            .trim_start_matches("https://")
                            .trim_start_matches("http://");
                        if let Some(iid) = after.split('/').next() {
                            if let Some(host) = project.split('/').next() {
                                let path = project.split('/').skip(1).collect::<Vec<_>>().join("/");
                                return Some(format!("{}/{}!{}", host, path, iid));
                            }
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
            if url.contains("/-/issues/") || url.contains("/-/work_items/") {
                let parts: Vec<&str> = url.split("/-/").collect();
                if parts.len() >= 2 {
                    let before = parts[0];
                    let after = parts[1];
                    let project = before
                        .trim_start_matches("https://")
                        .trim_start_matches("http://");
                    if let Some(iid) = after.split('/').next() {
                        if let Some(host) = project.split('/').next() {
                            let path = project.split('/').skip(1).collect::<Vec<_>>().join("/");
                            return Some(format!("{}/{}#{}", host, path, iid));
                        }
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
                Some(project.to_owned())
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
        string_value(metadata.and_then(|m| m.get("project"))).or_else(|| issue_key_prefix(key))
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
        string_value(
            metadata
                .and_then(|m| m.get("linearTeam"))
                .or_else(|| metadata.and_then(|m| m.get("teamKey"))),
        )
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
        key: Option<&str>,
        _metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        issue_key_prefix(key)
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
        key: Option<&str>,
        _metadata: Option<&Map<String, Value>>,
    ) -> Option<String> {
        issue_key_prefix(key)
    }
}
