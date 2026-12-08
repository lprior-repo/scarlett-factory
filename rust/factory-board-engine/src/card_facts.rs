#![allow(clippy::items_after_test_module)]
#![allow(clippy::collapsible_if)]
#![allow(clippy::manual_map)]
#![allow(dead_code)]
//! Card rule facts (`boards/card-facts.js`): the facts a rule's `when` condition can test about
//! a card. Pure over the item's metadata, source, and work item.

use serde_json::{Map, Value, json};

use crate::board_events::{author_trusted, trusted_pull_request_source};
use crate::provider_adapters::adapter_for;
use crate::pull_requests::{
    PULL_REQUEST_NUMBER_KEYS, PullRequestItem, WorkItemSources, is_open_pull_request_source,
    pointed_pull_request, pull_request_source_indices, pull_request_source_number, source_metadata,
    working_pull_request,
};

/// The source type a pull request card carries.
const PULL_REQUEST_SOURCE_TYPE: &str = "pull-request";

/// Facts a condition (`autoStartWhen`, `exitTool.autoApproveWhen`, an intake route's `when`)
/// can test about a card.
pub fn card_rule_facts(item: &Map<String, Value>) -> Map<String, Value> {
    let source = item.get("externalSource").filter(|s| !s.is_null());
    let metadata = item.get("metadata").and_then(Value::as_object);
    let stored = item.get("workItem").and_then(Value::as_object);

    // Get provider adapter and normalize
    let normalized = if let Some(source) = source {
        let provider = source
            .get("integrationId")
            .and_then(Value::as_str)
            .unwrap_or("github");
        let source_type = source_type(source);
        let adapter = adapter_for(provider, source_type);
        let url = source.get("url").and_then(Value::as_str);
        // Case 64 debug
        let integration_id = source.get("integrationId").and_then(Value::as_str);
        let external_id = source.get("externalId").and_then(Value::as_str);

        let normalized_source =
            adapter.to_source(source, url, integration_id, external_id, metadata);
        Some((adapter, source_type, normalized_source))
    } else {
        None
    };

    // Labels: stored or normalized
    let labels = if let Some(normalized) = &normalized {
        let (_, _, norm) = normalized;
        // Original JS: (stored ?? normalized)?.labels ?? []
        if stored.is_some() {
            // Stored workItem exists, use its labels field
            match stored.and_then(|s| s.get("labels")) {
                Some(Value::Null) => Value::Array(Vec::new()),
                Some(stored_labels) if stored_labels.is_array() => stored_labels.clone(),
                Some(_) => Value::Array(Vec::new()),
                None => Value::Array(Vec::new()),
            }
        } else {
            // No stored workItem, use normalized labels
            Value::Array(norm.labels.clone().into_iter().map(|l| json!(l)).collect())
        }
    } else {
        // No source: filter card metadata labels to strings only
        let arr: Vec<Value> = labels_from_metadata(metadata)
            .into_iter()
            .map(|l| json!(l))
            .collect();
        Value::Array(arr)
    };

    let pr_item = build_pr_item(item);
    let pointer = pointed_pull_request(&pr_item);
    let working = if source.is_some_and(|s| source_type(s) == PULL_REQUEST_SOURCE_TYPE) {
        None
    } else {
        working_pull_request(&pr_item, None).and_then(|i| {
            pr_item
                .work_item
                .as_ref()
                .and_then(|w| w.sources.as_ref())
                .and_then(|s| s.get(i))
        })
    };

    let pull_request_value = pointer
        .map(|p| {
            if p.fract() == 0.0 && p >= 0.0 && p <= u64::MAX as f64 {
                json!(p as u64)
            } else {
                json!(p)
            }
        })
        .or_else(|| {
            working.as_ref().and_then(|s| {
                is_open_pull_request_source(s)
                    .then(|| pull_request_source_number(s))
                    .flatten()
                    .map(|n| json!(n))
            })
        });

    let session_opened = if let Some(p) = pointer {
        if working.is_none() {
            true
        } else {
            working
                .as_ref()
                .map(|s| {
                    source_metadata(s).is_some_and(|meta| {
                        PULL_REQUEST_NUMBER_KEYS.iter().all(|key| {
                            meta.get(*key)
                                .and_then(Value::as_f64)
                                .is_none_or(|n| n != p)
                        })
                    })
                })
                .unwrap_or(true)
        }
    } else {
        false
    };

    let pull_request_trusted = if source.is_some_and(|s| source_type(s) == PULL_REQUEST_SOURCE_TYPE)
    {
        Some(json!(author_trusted(metadata)))
    } else if session_opened {
        Some(json!(true))
    } else if let Some(working) = working.as_ref() {
        Some(json!(trusted_pull_request_source(metadata, working)))
    } else {
        None
    };

    // Author: stored or normalized
    let author = if let Some(normalized) = &normalized {
        let (_, _, norm) = normalized;
        if stored.is_some() {
            // Stored workItem exists, use its author field
            match stored.and_then(|s| s.get("author")) {
                Some(Value::Null) => Some(json!(null)),
                Some(stored_author) => Some(stored_author.clone()),
                None => Some(json!(null)),
            }
        } else {
            // No stored workItem, use normalized author
            norm.author.clone().map(|a| json!(a)).or(Some(json!(null)))
        }
    } else {
        metadata
            .and_then(|m| m.get("author"))
            .filter(|a| a.is_string())
            .cloned()
    };

    // Key: stored or normalized
    let key = stored
        .and_then(|s| s.get("key"))
        .filter(|k| !k.is_null())
        .cloned()
        .or_else(|| {
            normalized
                .as_ref()
                .and_then(|(_, _, norm)| norm.key.as_deref().map(|s| json!(s)))
        });

    // State: stored or normalized
    let state = stored
        .and_then(|s| s.get("state"))
        .filter(|s| !s.is_null())
        .cloned()
        .or_else(|| {
            normalized
                .as_ref()
                .and_then(|(_, _, norm)| norm.state.as_deref().map(|s| json!(s)))
        });

    // Provider metadata: stored or normalized
    let provider_metadata_value = stored
        .and_then(|s| s.get("metadata"))
        .and_then(|m| if m.is_null() { None } else { Some(m) })
        .cloned()
        .or_else(|| {
            normalized
                .as_ref()
                .and_then(|(_, _, norm)| norm.metadata.clone().map(Value::Object))
        });
    let provider_metadata = provider_metadata_value
        .as_ref()
        .and_then(Value::as_object);

    // Repository: from adapter using key
    let repository = if let Some(normalized) = &normalized {
        let (adapter, _, _) = normalized;
        adapter
            .repository(
                key.as_ref().and_then(Value::as_str),
                provider_metadata.or(metadata),
            )
            .map(|s| json!(s))
    } else {
        None
    };

    // Compute assignees using the same logic as original JS
    let assignees_value = if source.is_some() {
        // Use provider metadata; if not an object, use null
        provider_metadata_value.as_ref()
    } else {
        None
    };
    let assignees = assignees_for_source(assignees_value, metadata);

    let own_pull_request = source.is_some_and(|s| source_type(s) == PULL_REQUEST_SOURCE_TYPE);
    let attached_open_pull_request = if pointer.is_some() && !own_pull_request {
        true
    } else if own_pull_request {
        // For own PR cards, check for OTHER attached open PRs
        pr_item
            .work_item
            .as_ref()
            .and_then(|w| w.sources.as_ref())
            .is_some_and(|sources| {
                sources.iter().skip(1).any(|s| {
                    is_open_pull_request_source(s) && pull_request_source_number(s).is_some()
                })
            })
    } else {
        pull_request_value.is_some()
    };

    let has_pr_sources = !pull_request_source_indices(&pr_item).is_empty();
    let links_issue = has_pr_sources && has_non_pr_source(item);

    let mut facts = Map::new();
    facts.insert("item.assignees".to_owned(), json!(assignees));
    facts.insert("item.labels".to_owned(), labels);
    if let Some(title) = item.get("title") {
        facts.insert("item.title".to_owned(), title.clone());
    }

    if let Some(author) = author {
        if !author.is_null() {
            if author.as_str().is_some() {
                facts.insert("item.author".to_owned(), author);
            }
        }
    }
    if let Some(key) = key {
        if let Some(key_str) = key.as_str() {
            facts.insert("item.key".to_owned(), Value::String(key_str.to_owned()));
        }
    }
    if let Some(state) = state {
        if let Some(state_str) = state.as_str() {
            facts.insert("item.state".to_owned(), Value::String(state_str.to_owned()));
        }
    }
    facts.insert("item.trusted".to_owned(), json!(author_trusted(metadata)));

    if let Some(pull_request_trusted) = pull_request_trusted {
        facts.insert("pullRequest.trusted".to_owned(), pull_request_trusted);
    }

    if source.is_some_and(|s| source_type(s) == PULL_REQUEST_SOURCE_TYPE) {
        let from_factory = metadata
            .and_then(|m| m.get("fromFactoryCard"))
            .filter(|v| v.as_bool() == Some(true));
        facts.insert(
            "pullRequest.fromFactory".to_owned(),
            json!(from_factory.is_some()),
        );
    }

    if let Some(pull_request) = pull_request_value {
        facts.insert("item.pullRequest".to_owned(), pull_request);
    }
    facts.insert(
        "item.hasPullRequest".to_owned(),
        json!(attached_open_pull_request),
    );
    facts.insert("item.hasIssue".to_owned(), json!(links_issue));

    if let Some(source) = source {
        let kind = source_type(source);
        let integration = source
            .get("integrationId")
            .and_then(Value::as_str)
            .map(String::from);
        let provider = stored
            .and_then(|s| s.get("provider"))
            .and_then(Value::as_str)
            .map(String::from)
            .or(integration.clone())
            .unwrap_or_default();
        facts.insert(
            "source.kind".to_owned(),
            json!(if kind == PULL_REQUEST_SOURCE_TYPE {
                "pull_request"
            } else {
                kind
            }),
        );
        if let Some(integration) = integration {
            facts.insert("source.integration".to_owned(), json!(integration));
        }
        facts.insert("source.provider".to_owned(), json!(provider));
        if let Some(repository) = repository {
            facts.insert("source.repository".to_owned(), json!(repository));
        }
    }

    for (_k, _v) in facts.iter() {}
    facts
}

fn build_pr_item(item: &Map<String, Value>) -> PullRequestItem {
    use crate::board_events::PullRequestSource;
    let metadata = item
        .get("metadata")
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    let sources = item
        .get("workItem")
        .and_then(Value::as_object)
        .and_then(|w| w.get("sources").and_then(Value::as_array))
        .map(|a| {
            a.iter()
                .filter_map(|v| serde_json::from_value::<PullRequestSource>(v.clone()).ok())
                .collect()
        })
        .map(|s| WorkItemSources { sources: Some(s) });
    PullRequestItem {
        metadata,
        work_item: sources,
    }
}

fn source_type(source: &Value) -> &str {
    source.get("type").and_then(Value::as_str).unwrap_or("")
}

fn labels_for(
    source: Option<&Value>,
    stored: Option<&Map<String, Value>>,
    metadata: Option<&Map<String, Value>>,
) -> Vec<String> {
    if source.is_some() {
        if let Some(stored) = stored {
            stored
                .get("labels")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|l| {
                            if let Value::Object(obj) = l {
                                obj.get("name").and_then(Value::as_str).map(String::from)
                            } else {
                                l.as_str().map(String::from)
                            }
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        }
    } else {
        labels_from_metadata(metadata)
    }
}

fn has_non_pr_source(item: &Map<String, Value>) -> bool {
    item.get("workItem")
        .and_then(Value::as_object)
        .and_then(|w| w.get("sources").and_then(Value::as_array))
        .map(|a| {
            a.iter()
                .any(|s| s.get("sourceType").and_then(Value::as_str) != Some("pull-request"))
        })
        .unwrap_or(false)
}

fn repository_for(
    source: Option<&Value>,
    key: &Option<Value>,
    provider_metadata: Option<&Value>,
) -> Option<String> {
    if let Some(source) = source {
        let integration = source.get("integrationId").and_then(Value::as_str);
        if integration == Some("linear") {
            return key
                .as_ref()
                .and_then(|k| k.as_str())
                .and_then(|k| k.split('-').next())
                .map(String::from);
        }
        if integration == Some("github") {
            return key
                .as_ref()
                .and_then(|k| k.as_str())
                .and_then(|k| k.split('#').next())
                .map(String::from);
        }
    }
    provider_metadata
        .and_then(|m| m.get("repository"))
        .and_then(Value::as_str)
        .map(String::from)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::from_str;

    fn item(json: &str) -> Map<String, Value> {
        from_str(json).expect("invalid test item JSON")
    }

    #[test]
    fn local_card_with_labels_and_assignees() {
        let i = item(
            r#"{
            "id": "w-1",
            "title": "Local task",
            "metadata": {
                "labels": ["bug", "urgent"],
                "assignees": ["alice", "bob"],
                "author": "carol"
            }
        }"#,
        );
        let facts = card_rule_facts(&i);
        assert_eq!(
            facts.get("item.labels").expect("labels"),
            &json!(["bug", "urgent"])
        );
        assert_eq!(
            facts.get("item.title").expect("title"),
            &json!("Local task")
        );
        assert_eq!(facts.get("item.author").expect("author"), &json!("carol"));
        assert_eq!(
            facts.get("item.assignees").expect("assignees"),
            &json!(["alice", "bob"])
        );
        assert_eq!(facts.get("item.trusted").expect("trusted"), &json!(false));
        assert_eq!(
            facts.get("item.hasPullRequest").expect("hasPR"),
            &json!(false)
        );
        assert_eq!(facts.get("item.hasIssue").expect("hasIssue"), &json!(false));
    }

    #[test]
    fn local_card_single_assignee() {
        let i = item(
            r#"{
            "id": "w-2",
            "title": "Single assignee",
            "metadata": { "assignee": "dave" }
        }"#,
        );
        let facts = card_rule_facts(&i);
        assert_eq!(
            facts.get("item.assignees").expect("assignees"),
            &json!(["dave"])
        );
        assert_eq!(facts.get("item.labels").expect("labels"), &json!([]));
    }

    #[test]
    fn local_card_no_metadata() {
        let i = item(r#"{"id": "w-3", "title": "Minimal"}"#);
        let facts = card_rule_facts(&i);
        assert_eq!(facts.get("item.labels").expect("labels"), &json!([]));
        assert_eq!(facts.get("item.assignees").expect("assignees"), &json!([]));
        assert!(facts.get("item.author").is_none());
    }

    #[test]
    fn github_issue_card() {
        let i = item(
            r#"{
            "id": "w-4",
            "title": "GitHub issue",
            "externalSource": {
                "type": "issue",
                "integrationId": "github",
                "externalId": "123",
                "url": "https://github.com/acme/app/issues/123"
            },
            "workItem": {
                "key": "acme/app#123",
                "labels": ["bug", "triaged"],
                "author": "octocat",
                "state": "open",
                "provider": "github"
            },
            "metadata": {}
        }"#,
        );
        let facts = card_rule_facts(&i);
        assert_eq!(
            facts.get("item.labels").expect("labels"),
            &json!(["bug", "triaged"])
        );
        assert_eq!(facts.get("item.key").expect("key"), &json!("acme/app#123"));
        assert_eq!(facts.get("item.state").expect("state"), &json!("open"));
        assert_eq!(facts.get("item.trusted").expect("trusted"), &json!(false));
        assert_eq!(facts.get("source.kind").expect("kind"), &json!("issue"));
        assert_eq!(
            facts.get("source.integration").expect("integration"),
            &json!("github")
        );
        assert_eq!(
            facts.get("source.provider").expect("provider"),
            &json!("github")
        );
        assert_eq!(
            facts.get("item.hasPullRequest").expect("hasPR"),
            &json!(false)
        );
        assert!(facts.get("pullRequest.trusted").is_none());
    }
}
fn labels_from_metadata(metadata: Option<&Map<String, Value>>) -> Vec<String> {
    match metadata.and_then(|m| m.get("labels")) {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        _ => vec![],
    }
}

fn assignees_for_source(
    provider_metadata: Option<&Value>,
    card_metadata: Option<&Map<String, Value>>,
) -> Vec<String> {
    // If there's a source with provider metadata, use it; otherwise use card metadata
    let md = if provider_metadata.is_some() {
        // Provider metadata is available, but might not be an object
        provider_metadata.and_then(Value::as_object)
    } else {
        // No provider metadata, use card metadata
        card_metadata
    };
    if let Some(m) = md {
        // Try assignees list first
        if let Some(list) = m.get("assignees").and_then(Value::as_array) {
            let filtered: Vec<String> = list
                .iter()
                .filter_map(|a| {
                    if let Value::Object(obj) = a {
                        obj.get("name").and_then(Value::as_str).map(String::from)
                    } else {
                        a.as_str().map(String::from)
                    }
                })
                .collect();
            if !filtered.is_empty() {
                return filtered;
            }
        }
        // Fall back to single assignee
        if let Some(one) = m.get("assignee").and_then(Value::as_str) {
            if !one.is_empty() {
                return vec![one.to_owned()];
            }
        }
    }
    Vec::new()
}
