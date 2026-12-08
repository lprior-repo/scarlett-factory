//! `cardRuleFacts` (`boards/card-facts.ts`): the facts a rule condition can test about a card, its
//! labels, title, author, key, state, assignees, trust, pull request and source. Pure over the
//! card record. A record the original throws on is an error here too.

use serde_json::{Map, Value};

use crate::board_events::author_trusted;

mod provider;
mod pull_requests;

use provider::{adapter_for, normalize, repository};
use pull_requests::{
    is_open, is_pull_request_source, pointed_pull_request, pull_request_sources, source_number,
    trusted, working_pull_request,
};

/// The value a field reads as when the card or source is not an object: JavaScript reads every
/// field of a non-object as `undefined`, which this `null` reproduces through `get`.
static NULL: Value = Value::Null;

/// Why a card record cannot be read: the original throws on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardFactsError {
    /// The card itself is `null`.
    ItemMissing,
    /// The work item's `sources` is present but not a list.
    SourcesNotList,
    /// The work item's source list holds a `null` entry.
    SourceEntryMissing,
}

impl std::fmt::Display for CardFactsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ItemMissing => "card is null",
            Self::SourcesNotList => "work item sources is not a list",
            Self::SourceEntryMissing => "work item source entry is null",
        })
    }
}

impl std::error::Error for CardFactsError {}

/// The field `key` of an object; `None` for a missing field and for any non-object value.
fn field<'a>(object: &'a Value, key: &str) -> Option<&'a Value> {
    object.as_object()?.get(key)
}

/// A value that is present: `None` for `null`, as JavaScript `??` treats it.
fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `stringValue`: the value when it is a non-empty string.
fn string_value(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// `stringList`: the strings of a list, a string entry as itself and an object entry by its
/// string `name`; anything else in the list, and any non-list, reads as nothing.
fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| match entry {
                    Value::String(text) => Some(text.clone()),
                    Value::Object(object) => match object.get("name") {
                        Some(Value::String(name)) => Some(name.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `item.workItem?.sources ?? []`, checked the way every reader of it is: a list whose entries
/// are all objects. The original throws on anything else.
fn sources_of(stored: Option<&Value>) -> Result<Vec<&Value>, CardFactsError> {
    match present(stored.and_then(|work_item| field(work_item, "sources"))) {
        None => Ok(Vec::new()),
        Some(Value::Array(entries)) => {
            if entries.iter().any(Value::is_null) {
                Err(CardFactsError::SourceEntryMissing)
            } else {
                Ok(entries.iter().collect())
            }
        }
        Some(_) => Err(CardFactsError::SourcesNotList),
    }
}

/// `assignees(metadata)`: the listed assignees, else the one assignee, else none.
fn assignees(metadata: &Value) -> Vec<String> {
    let listed = string_list(field(metadata, "assignees"));
    if !listed.is_empty() {
        return listed;
    }
    string_value(field(metadata, "assignee"))
        .into_iter()
        .collect()
}

fn strings_value(values: Vec<String>) -> Value {
    Value::Array(values.into_iter().map(Value::String).collect())
}

/// The facts of a card, keyed by the names a rule condition uses. A field the original leaves
/// `undefined` is absent from the map; a field it sets to `null` is present as `null`.
pub fn card_rule_facts(item: &Value) -> Result<Map<String, Value>, CardFactsError> {
    if item.is_null() {
        return Err(CardFactsError::ItemMissing);
    }
    let metadata = present(field(item, "metadata")).unwrap_or(&NULL);
    let source = field(item, "externalSource").filter(|source| truthy(source));
    let stored = present(field(item, "workItem"));
    let sources = sources_of(stored)?;
    let pull_request_list = pull_request_sources(&sources);

    let own = source.is_some_and(|source| {
        field(source, "type").and_then(Value::as_str) == Some("pull-request")
    });
    let working = if own {
        None
    } else {
        working_pull_request(metadata, &pull_request_list)
    };
    let pointer = pointed_pull_request(metadata, &pull_request_list);
    let pointer_number = pointer.and_then(Value::as_f64);
    let pull_request_number = working.and_then(source_number).map(|(_, number)| number);
    let session_opened =
        pointer.is_some() && working.is_none_or(|_| pull_request_number != pointer_number);

    let pull_request: Option<Value> = match pointer {
        Some(pointer) => Some(pointer.clone()),
        None => working
            .filter(|working| is_open(working))
            .and_then(source_number)
            .map(|(number, _)| number.clone()),
    };
    let pull_request_trusted: Option<bool> = if own {
        Some(author_trusted(metadata.as_object()))
    } else if session_opened {
        Some(true)
    } else {
        working.map(|working| trusted(metadata, working))
    };

    let attached_open_pull_request = if own {
        sources.iter().skip(1).any(|source| {
            is_pull_request_source(source) && is_open(source) && source_number(source).is_some()
        })
    } else {
        pull_request.is_some()
    };
    let links_issue = !pull_request_list.is_empty()
        && sources.iter().any(|source| {
            field(source, "sourceType").and_then(Value::as_str) != Some("pull-request")
        });

    let adapter = source.map(adapter_for);
    let normalized = source.map(|source| normalize(adapter_for(source), source, Some(metadata)));

    let key: Option<Value> = present(stored.and_then(|work_item| field(work_item, "key")))
        .cloned()
        .or_else(|| {
            normalized
                .as_ref()
                .and_then(|normalized| normalized.key.clone())
                .map(Value::String)
        });
    let state: Option<Value> = present(stored.and_then(|work_item| field(work_item, "state")))
        .cloned()
        .or_else(|| {
            normalized
                .as_ref()
                .and_then(|normalized| normalized.state.clone())
                .map(Value::String)
        });
    let provider_metadata: Option<Value> =
        present(stored.and_then(|work_item| field(work_item, "metadata")))
            .cloned()
            .or_else(|| {
                normalized
                    .as_ref()
                    .and_then(|normalized| normalized.metadata.clone())
            });

    let mut facts = Map::new();
    let labels = match (source, stored) {
        (Some(_), Some(work_item)) => present(field(work_item, "labels"))
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
        (Some(_), None) => normalized.as_ref().map_or_else(
            || Value::Array(Vec::new()),
            |normalized| strings_value(normalized.labels.clone()),
        ),
        (None, _) => Value::Array(
            field(metadata, "labels")
                .and_then(Value::as_array)
                .map(|labels| {
                    labels
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|label| Value::String(label.to_owned()))
                        .collect()
                })
                .unwrap_or_default(),
        ),
    };
    facts.insert("item.labels".to_owned(), labels);
    if let Some(title) = field(item, "title") {
        facts.insert("item.title".to_owned(), title.clone());
    }

    let author: Option<Value> = if source.is_some() {
        match stored {
            Some(work_item) => present(field(work_item, "author")).cloned(),
            None => normalized
                .as_ref()
                .and_then(|normalized| normalized.author.clone())
                .map(Value::String),
        }
    } else {
        field(metadata, "author")
            .filter(|author| author.is_string())
            .cloned()
    };
    if let Some(author) = author {
        facts.insert("item.author".to_owned(), author);
    }
    if let Some(key) = &key {
        facts.insert("item.key".to_owned(), key.clone());
    }
    if let Some(state) = &state {
        facts.insert("item.state".to_owned(), state.clone());
    }

    let assignee_source = match &provider_metadata {
        Some(provider_metadata) if source.is_some() => provider_metadata,
        _ if source.is_some() => &NULL,
        _ => metadata,
    };
    facts.insert(
        "item.assignees".to_owned(),
        strings_value(assignees(assignee_source)),
    );
    facts.insert(
        "item.trusted".to_owned(),
        Value::Bool(author_trusted(metadata.as_object())),
    );
    if let Some(trusted) = pull_request_trusted {
        facts.insert("pullRequest.trusted".to_owned(), Value::Bool(trusted));
    }
    if own {
        facts.insert(
            "pullRequest.fromFactory".to_owned(),
            Value::Bool(field(metadata, "fromFactoryCard") == Some(&Value::Bool(true))),
        );
    }
    if let Some(pull_request) = pull_request {
        facts.insert("item.pullRequest".to_owned(), pull_request);
    }
    facts.insert(
        "item.hasPullRequest".to_owned(),
        Value::Bool(attached_open_pull_request),
    );
    facts.insert("item.hasIssue".to_owned(), Value::Bool(links_issue));

    if let (Some(source), Some(adapter), Some(normalized)) = (source, adapter, &normalized) {
        let kind = if own {
            Some(Value::String("pull_request".to_owned()))
        } else {
            field(source, "type").cloned()
        };
        if let Some(kind) = kind {
            facts.insert("source.kind".to_owned(), kind);
        }
        let integration = field(source, "integrationId").cloned();
        if let Some(integration) = &integration {
            facts.insert("source.integration".to_owned(), integration.clone());
        }
        let provider = present(stored.and_then(|work_item| field(work_item, "provider")))
            .cloned()
            .or_else(|| present(normalized.provider.as_ref()).cloned())
            .or(integration);
        if let Some(provider) = provider {
            facts.insert("source.provider".to_owned(), provider);
        }
        let repository = repository(
            adapter,
            key.as_ref(),
            provider_metadata.as_ref().unwrap_or(&NULL),
        );
        if let Some(repository) = repository {
            facts.insert("source.repository".to_owned(), Value::String(repository));
        }
    }
    Ok(facts)
}
