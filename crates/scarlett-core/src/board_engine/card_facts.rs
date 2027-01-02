use serde_json::{Map, Value};

use crate::board_engine::board_events::author_trusted;

mod provider;
mod pull_requests;

use provider::{Adapter, Normalized, adapter_for, normalize, repository};
use pull_requests::{
    is_open, is_pull_request_source, pointed_pull_request, pull_request_sources, source_number,
    trusted, working_pull_request,
};

static NULL: Value = Value::Null;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardFactsError {
    ItemMissing,
    SourcesNotList,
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

fn field<'a>(object: &'a Value, key: &str) -> Option<&'a Value> {
    object.as_object()?.get(key)
}

fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

fn string_value(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn string_entry(entry: &Value) -> Option<String> {
    match entry {
        Value::String(text) => Some(text.clone()),
        Value::Object(object) => match object.get("name") {
            Some(Value::String(name)) => Some(name.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    let entries = match value.and_then(Value::as_array) {
        Some(entries) => entries,
        None => return Vec::new(),
    };
    entries.iter().filter_map(string_entry).collect()
}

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

struct FactContext<'a> {
    item: &'a Value,
    metadata: &'a Value,
    source: Option<&'a Value>,
    stored: Option<&'a Value>,
    own: bool,
    pull_request: Option<Value>,
    pull_request_trusted: Option<bool>,
    attached_open_pull_request: bool,
    links_issue: bool,
    adapter: Option<Adapter>,
    normalized: Option<Normalized>,
    key: Option<Value>,
    state: Option<Value>,
    provider_metadata: Option<Value>,
}

struct PullRequestState {
    pull_request: Option<Value>,
    pull_request_trusted: Option<bool>,
    attached_open_pull_request: bool,
    links_issue: bool,
}

struct SourceState {
    adapter: Option<Adapter>,
    normalized: Option<Normalized>,
    key: Option<Value>,
    state: Option<Value>,
    provider_metadata: Option<Value>,
}

fn stored_or_normalized(
    stored: Option<&Value>,
    normalized: &Option<Normalized>,
    name: &str,
    take: fn(&Normalized) -> Option<String>,
) -> Option<Value> {
    present(stored.and_then(|work_item| field(work_item, name)))
        .cloned()
        .or_else(|| normalized.as_ref().and_then(take).map(Value::String))
}

fn own_pull_request(source: Option<&Value>) -> bool {
    source
        .is_some_and(|source| field(source, "type").and_then(Value::as_str) == Some("pull-request"))
}

fn pull_request_state(metadata: &Value, own: bool, sources: &[&Value]) -> PullRequestState {
    let pull_request_list = pull_request_sources(sources);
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

    PullRequestState {
        pull_request,
        pull_request_trusted,
        attached_open_pull_request,
        links_issue,
    }
}

fn source_state(metadata: &Value, source: Option<&Value>, stored: Option<&Value>) -> SourceState {
    let adapter = source.map(adapter_for);
    let normalized = source.map(|source| normalize(adapter_for(source), source, Some(metadata)));
    let key = stored_or_normalized(stored, &normalized, "key", |normalized| {
        normalized.key.clone()
    });
    let state = stored_or_normalized(stored, &normalized, "state", |normalized| {
        normalized.state.clone()
    });
    let provider_metadata = present(stored.and_then(|work_item| field(work_item, "metadata")))
        .cloned()
        .or_else(|| {
            normalized
                .as_ref()
                .and_then(|normalized| normalized.metadata.clone())
        });
    SourceState {
        adapter,
        normalized,
        key,
        state,
        provider_metadata,
    }
}

fn build_context<'a>(item: &'a Value, sources: &[&'a Value]) -> FactContext<'a> {
    let metadata = match present(field(item, "metadata")) {
        Some(value) => value,
        None => &NULL,
    };
    let source = field(item, "externalSource").filter(|source| source.is_object());
    let stored = present(field(item, "workItem"));
    let own = own_pull_request(source);
    let pull_requests = pull_request_state(metadata, own, sources);
    let source_fields = source_state(metadata, source, stored);

    FactContext {
        item,
        metadata,
        source,
        stored,
        own,
        pull_request: pull_requests.pull_request,
        pull_request_trusted: pull_requests.pull_request_trusted,
        attached_open_pull_request: pull_requests.attached_open_pull_request,
        links_issue: pull_requests.links_issue,
        adapter: source_fields.adapter,
        normalized: source_fields.normalized,
        key: source_fields.key,
        state: source_fields.state,
        provider_metadata: source_fields.provider_metadata,
    }
}

fn item_facts(context: &FactContext<'_>, facts: &mut Map<String, Value>) {
    let labels = match (context.source, context.stored) {
        (Some(_), Some(work_item)) => match present(field(work_item, "labels")) {
            Some(labels) => labels.clone(),
            None => Value::Array(Vec::new()),
        },
        (Some(_), None) => context.normalized.as_ref().map_or_else(
            || Value::Array(Vec::new()),
            |normalized| strings_value(normalized.labels.clone()),
        ),
        (None, _) => Value::Array(
            match field(context.metadata, "labels").and_then(Value::as_array) {
                Some(labels) => labels
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|label| Value::String(label.to_owned()))
                    .collect(),
                None => Vec::new(),
            },
        ),
    };
    facts.insert("item.labels".to_owned(), labels);
    if let Some(title) = field(context.item, "title") {
        facts.insert("item.title".to_owned(), title.clone());
    }

    let author: Option<Value> = if context.source.is_some() {
        match context.stored {
            Some(work_item) => present(field(work_item, "author")).cloned(),
            None => context
                .normalized
                .as_ref()
                .and_then(|normalized| normalized.author.clone())
                .map(Value::String),
        }
    } else {
        field(context.metadata, "author")
            .filter(|author| author.is_string())
            .cloned()
    };
    if let Some(author) = author {
        facts.insert("item.author".to_owned(), author);
    }
    if let Some(key) = &context.key {
        facts.insert("item.key".to_owned(), key.clone());
    }
    if let Some(state) = &context.state {
        facts.insert("item.state".to_owned(), state.clone());
    }

    let assignee_source = match &context.provider_metadata {
        Some(provider_metadata) if context.source.is_some() => provider_metadata,
        _ if context.source.is_some() => &NULL,
        _ => context.metadata,
    };
    facts.insert(
        "item.assignees".to_owned(),
        strings_value(assignees(assignee_source)),
    );
    facts.insert(
        "item.trusted".to_owned(),
        Value::Bool(author_trusted(context.metadata.as_object())),
    );
}

fn pull_request_facts(context: &FactContext<'_>, facts: &mut Map<String, Value>) {
    if let Some(trusted) = context.pull_request_trusted {
        facts.insert("pullRequest.trusted".to_owned(), Value::Bool(trusted));
    }
    if context.own {
        facts.insert(
            "pullRequest.fromFactory".to_owned(),
            Value::Bool(field(context.metadata, "fromFactoryCard") == Some(&Value::Bool(true))),
        );
    }
    if let Some(pull_request) = &context.pull_request {
        facts.insert("item.pullRequest".to_owned(), pull_request.clone());
    }
    facts.insert(
        "item.hasPullRequest".to_owned(),
        Value::Bool(context.attached_open_pull_request),
    );
    facts.insert("item.hasIssue".to_owned(), Value::Bool(context.links_issue));
}

fn source_facts(context: &FactContext<'_>, facts: &mut Map<String, Value>) {
    let (Some(source), Some(adapter), Some(normalized)) =
        (context.source, context.adapter, &context.normalized)
    else {
        return;
    };
    let kind = if context.own {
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
    let provider = present(
        context
            .stored
            .and_then(|work_item| field(work_item, "provider")),
    )
    .cloned()
    .or_else(|| present(normalized.provider.as_ref()).cloned())
    .or(integration);
    if let Some(provider) = provider {
        facts.insert("source.provider".to_owned(), provider);
    }
    let provider_metadata = match context.provider_metadata.as_ref() {
        Some(metadata) => metadata,
        None => &NULL,
    };
    let repository = repository(adapter, context.key.as_ref(), provider_metadata);
    if let Some(repository) = repository {
        facts.insert("source.repository".to_owned(), Value::String(repository));
    }
}

pub fn card_rule_facts(item: &Value) -> Result<Map<String, Value>, CardFactsError> {
    if item.is_null() {
        return Err(CardFactsError::ItemMissing);
    }
    let stored = present(field(item, "workItem"));
    let sources = sources_of(stored)?;
    let context = build_context(item, &sources);

    let mut facts = Map::new();
    item_facts(&context, &mut facts);
    pull_request_facts(&context, &mut facts);
    source_facts(&context, &mut facts);
    Ok(facts)
}
