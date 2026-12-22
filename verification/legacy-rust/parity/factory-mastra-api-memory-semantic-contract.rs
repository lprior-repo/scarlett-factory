use serde_json::{Map, Value, json};

pub const DEFAULT_LIMIT: usize = 20;
pub const MAX_LIMIT: usize = 100;
pub const MAX_ID_BYTES: usize = 512;
pub const MAX_QUERY_BYTES: usize = 8_192;
pub const MAX_MEMORY_CONFIG_BYTES: usize = 16_384;
pub const MAX_CONTEXT_MESSAGES: usize = 20;

const QUERY_FIELDS: [&str; 6] = [
    "agentId",
    "resourceId",
    "threadId",
    "searchQuery",
    "limit",
    "memoryConfig",
];

#[derive(Clone, Debug, PartialEq)]
pub struct SearchRequest {
    pub agent_id: String,
    pub resource_id: String,
    pub thread_id: Option<String>,
    pub query: String,
    pub limit: usize,
    pub memory_config: MemoryConfigOverride,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryConfigOverride {
    pub semantic_recall: Option<SemanticRecallOverride>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SemanticRecallOverride {
    Disabled,
    Enabled(SemanticRecallOptions),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SemanticRecallOptions {
    pub top_k: Option<usize>,
    pub message_range: Option<MessageRange>,
    pub scope: Option<SearchScope>,
    pub threshold: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageRange {
    pub before: usize,
    pub after: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchScope {
    Resource,
    Thread,
}

impl SearchScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Resource => "resource",
            Self::Thread => "thread",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchType {
    Semantic,
    Text,
}

impl SearchType {
    fn as_str(self) -> &'static str {
        match self {
            Self::Semantic => "semantic",
            Self::Text => "text",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchMode {
    pub scope: SearchScope,
    pub search_type: SearchType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidSearchRequest {
    pub field: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionError {
    InvalidHit,
    TooManyHits,
}

#[derive(Clone, Copy)]
pub struct MessageWindow<'a> {
    pub before: &'a [Value],
    pub after: &'a [Value],
}

#[derive(Clone, Copy)]
pub struct AuthorizedNativeHit<'a> {
    pub message: &'a Value,
    pub thread: Option<&'a Value>,
    pub context: Option<MessageWindow<'a>>,
    pub score: Option<f64>,
}

impl SearchRequest {
    pub fn resolve_mode(&self, configured: SearchMode) -> SearchMode {
        match self.memory_config.semantic_recall.as_ref() {
            Some(SemanticRecallOverride::Disabled) => SearchMode {
                scope: SearchScope::Resource,
                search_type: SearchType::Text,
            },
            Some(SemanticRecallOverride::Enabled(options)) => SearchMode {
                scope: options.scope.unwrap_or(configured.scope),
                search_type: SearchType::Semantic,
            },
            None => configured,
        }
    }

    pub fn parse<I, K, V>(pairs: I) -> Result<Self, InvalidSearchRequest>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut agent_id: Option<String> = None;
        let mut resource_id: Option<String> = None;
        let mut thread_id: Option<String> = None;
        let mut search_query: Option<String> = None;
        let mut limit: Option<String> = None;
        let mut memory_config: Option<String> = None;
        for (key, value) in pairs {
            let key = key.as_ref();
            let value = value.as_ref().to_owned();
            if !QUERY_FIELDS.contains(&key) {
                return Err(InvalidSearchRequest { field: "query" });
            }
            let maximum = match key {
                "agentId" | "resourceId" | "threadId" => MAX_ID_BYTES,
                "searchQuery" => MAX_QUERY_BYTES,
                "limit" => 32,
                "memoryConfig" => MAX_MEMORY_CONFIG_BYTES,
                _ => 0,
            };
            if value.len() > maximum {
                let field = match key {
                    "agentId" => "agentId",
                    "resourceId" => "resourceId",
                    "threadId" => "threadId",
                    "searchQuery" => "searchQuery",
                    "limit" => "limit",
                    _ => "memoryConfig",
                };
                return Err(InvalidSearchRequest { field });
            }
            let destination = match key {
                "agentId" => &mut agent_id,
                "resourceId" => &mut resource_id,
                "threadId" => &mut thread_id,
                "searchQuery" => &mut search_query,
                "limit" => &mut limit,
                "memoryConfig" => &mut memory_config,
                _ => return Err(InvalidSearchRequest { field: "query" }),
            };
            if destination.is_some() {
                return Err(InvalidSearchRequest { field: "query" });
            }
            *destination = Some(value);
        }
        let agent_id = bounded_id(agent_id.as_deref(), "agentId")?;
        let resource_id = bounded_id(resource_id.as_deref(), "resourceId")?;
        let thread_id = thread_id
            .as_deref()
            .map(|value| bounded_id(Some(value), "threadId"))
            .transpose()?;
        let query = search_query
            .filter(|value| !value.is_empty() && value.len() <= MAX_QUERY_BYTES)
            .ok_or(InvalidSearchRequest {
                field: "searchQuery",
            })?
            .to_owned();
        let limit = limit.as_deref().map_or(Ok(DEFAULT_LIMIT), parse_limit)?;
        let memory_config = memory_config
            .as_deref()
            .map(parse_memory_config)
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            agent_id,
            resource_id,
            thread_id,
            query,
            limit,
            memory_config,
        })
    }
}

fn bounded_id(value: Option<&str>, field: &'static str) -> Result<String, InvalidSearchRequest> {
    match value {
        Some(value)
            if !value.is_empty()
                && value.len() <= MAX_ID_BYTES
                && !value.chars().any(char::is_control) =>
        {
            Ok(value.to_owned())
        }
        _ => Err(InvalidSearchRequest { field }),
    }
}

fn parse_limit(raw: &str) -> Result<usize, InvalidSearchRequest> {
    let number = raw
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite() && *number >= 0.0 && *number <= MAX_LIMIT as f64)
        .ok_or(InvalidSearchRequest { field: "limit" })?;
    Ok(number.trunc() as usize)
}

fn parse_memory_config(raw: &str) -> Result<MemoryConfigOverride, InvalidSearchRequest> {
    if raw.len() > MAX_MEMORY_CONFIG_BYTES {
        return Err(InvalidSearchRequest {
            field: "memoryConfig",
        });
    }
    let value: Value = serde_json::from_str(raw).map_err(|_| InvalidSearchRequest {
        field: "memoryConfig",
    })?;
    let Some(config) = value.as_object() else {
        return Err(InvalidSearchRequest {
            field: "memoryConfig",
        });
    };
    let semantic_recall = config
        .get("semanticRecall")
        .map(parse_semantic_recall)
        .transpose()?;
    Ok(MemoryConfigOverride { semantic_recall })
}

fn parse_semantic_recall(value: &Value) -> Result<SemanticRecallOverride, InvalidSearchRequest> {
    match value {
        Value::Bool(false) => Ok(SemanticRecallOverride::Disabled),
        Value::Bool(true) => Ok(SemanticRecallOverride::Enabled(
            SemanticRecallOptions::default(),
        )),
        Value::Object(options) => {
            let top_k = options
                .get("topK")
                .map(|value| bounded_integer(value, MAX_LIMIT, "memoryConfig"))
                .transpose()?;
            let message_range = options
                .get("messageRange")
                .map(parse_message_range)
                .transpose()?;
            let scope = options.get("scope").map(parse_scope).transpose()?;
            let threshold = options.get("threshold").map(parse_threshold).transpose()?;
            Ok(SemanticRecallOverride::Enabled(SemanticRecallOptions {
                top_k,
                message_range,
                scope,
                threshold,
            }))
        }
        _ => Err(InvalidSearchRequest {
            field: "memoryConfig",
        }),
    }
}

fn parse_message_range(value: &Value) -> Result<MessageRange, InvalidSearchRequest> {
    match value {
        Value::Number(_) => {
            let range = bounded_integer(value, MAX_CONTEXT_MESSAGES, "memoryConfig")?;
            Ok(MessageRange {
                before: range,
                after: range,
            })
        }
        Value::Object(range) => Ok(MessageRange {
            before: range
                .get("before")
                .map(|value| bounded_integer(value, MAX_CONTEXT_MESSAGES, "memoryConfig"))
                .transpose()?
                .ok_or(InvalidSearchRequest {
                    field: "memoryConfig",
                })?,
            after: range
                .get("after")
                .map(|value| bounded_integer(value, MAX_CONTEXT_MESSAGES, "memoryConfig"))
                .transpose()?
                .ok_or(InvalidSearchRequest {
                    field: "memoryConfig",
                })?,
        }),
        _ => Err(InvalidSearchRequest {
            field: "memoryConfig",
        }),
    }
}

fn bounded_integer(
    value: &Value,
    maximum: usize,
    field: &'static str,
) -> Result<usize, InvalidSearchRequest> {
    value
        .as_f64()
        .filter(|number| number.is_finite() && *number >= 0.0 && *number <= maximum as f64)
        .map(|number| number.trunc() as usize)
        .ok_or(InvalidSearchRequest { field })
}

fn parse_scope(value: &Value) -> Result<SearchScope, InvalidSearchRequest> {
    match value.as_str() {
        Some("resource") => Ok(SearchScope::Resource),
        Some("thread") => Ok(SearchScope::Thread),
        _ => Err(InvalidSearchRequest {
            field: "memoryConfig",
        }),
    }
}

fn parse_threshold(value: &Value) -> Result<f64, InvalidSearchRequest> {
    value
        .as_f64()
        .filter(|number| number.is_finite() && (0.0..=1.0).contains(number))
        .ok_or(InvalidSearchRequest {
            field: "memoryConfig",
        })
}

pub fn project_response(
    request: &SearchRequest,
    hits: &[AuthorizedNativeHit<'_>],
    configured_mode: SearchMode,
) -> Result<Value, ProjectionError> {
    let mode = request.resolve_mode(configured_mode);
    if hits.len() > MAX_LIMIT {
        return Err(ProjectionError::TooManyHits);
    }
    let hits = if request.limit == 0 { &hits[..0] } else { hits };
    let mut projected = hits
        .iter()
        .map(|hit| project_hit(request, hit, mode.scope))
        .collect::<Result<Vec<_>, _>>()?;
    projected.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    let results = projected
        .into_iter()
        .take(request.limit)
        .map(|hit| hit.value)
        .collect::<Vec<_>>();
    let count = results.len();
    let mut response = Map::from_iter([
        ("results".to_owned(), json!(results)),
        ("count".to_owned(), json!(count)),
        ("query".to_owned(), json!(request.query)),
    ]);
    response.insert("searchScope".to_owned(), json!(mode.scope.as_str()));
    response.insert("searchType".to_owned(), json!(mode.search_type.as_str()));
    Ok(Value::Object(response))
}

struct ProjectedHit {
    created_at: String,
    value: Value,
}

fn project_hit(
    request: &SearchRequest,
    hit: &AuthorizedNativeHit<'_>,
    scope: SearchScope,
) -> Result<ProjectedHit, ProjectionError> {
    let id = required_text(hit.message, "id")?;
    let role = required_text(hit.message, "role")?;
    let created_at = required_text(hit.message, "createdAt")?;
    if hit.message.get("resourceId").and_then(Value::as_str) != Some(request.resource_id.as_str()) {
        return Err(ProjectionError::InvalidHit);
    }
    let thread_id = hit
        .message
        .get("threadId")
        .and_then(Value::as_str)
        .or(request.thread_id.as_deref());
    let Some(thread_id) = thread_id else {
        return Err(ProjectionError::InvalidHit);
    };
    if scope == SearchScope::Thread
        && request
            .thread_id
            .as_deref()
            .is_some_and(|requested| requested != thread_id)
    {
        return Err(ProjectionError::InvalidHit);
    }
    if id.is_empty()
        || id.len() > MAX_ID_BYTES
        || id.chars().any(char::is_control)
        || thread_id.chars().any(char::is_control)
        || role.is_empty()
        || role.len() > 64
        || created_at.is_empty()
        || created_at.len() > 64
        || created_at.chars().any(char::is_control)
        || thread_id.is_empty()
        || thread_id.len() > MAX_ID_BYTES
    {
        return Err(ProjectionError::InvalidHit);
    }
    let title = if let Some(thread) = hit.thread {
        if required_text(thread, "id")? != thread_id
            || required_text(thread, "resourceId")? != request.resource_id
        {
            return Err(ProjectionError::InvalidHit);
        }
        thread
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.is_empty())
            .unwrap_or(thread_id)
    } else {
        if request.thread_id.as_deref() != Some(thread_id) {
            return Err(ProjectionError::InvalidHit);
        }
        thread_id
    };
    let mut result = Map::from_iter([
        ("id".to_owned(), json!(id)),
        ("role".to_owned(), json!(role)),
        (
            "content".to_owned(),
            json!(text_content(hit.message.get("content"))),
        ),
        ("createdAt".to_owned(), json!(created_at)),
        ("threadId".to_owned(), json!(thread_id)),
        ("threadTitle".to_owned(), json!(title)),
    ]);
    if let Some(score) = hit.score {
        if !score.is_finite() {
            return Err(ProjectionError::InvalidHit);
        }
        result.insert("score".to_owned(), json!(score));
    }
    if let Some(window) = hit.context {
        let before = project_context_messages(request, thread_id, window.before)?;
        let after = project_context_messages(request, thread_id, window.after)?;
        result.insert(
            "context".to_owned(),
            json!({"before": before, "after": after}),
        );
    }
    Ok(ProjectedHit {
        created_at: created_at.to_owned(),
        value: Value::Object(result),
    })
}

fn project_context_messages(
    request: &SearchRequest,
    thread_id: &str,
    messages: &[Value],
) -> Result<Vec<Value>, ProjectionError> {
    if messages.len() > MAX_CONTEXT_MESSAGES {
        return Err(ProjectionError::InvalidHit);
    }
    messages
        .iter()
        .map(|message| {
            if required_text(message, "resourceId")? != request.resource_id
                || required_text(message, "threadId")? != thread_id
            {
                return Err(ProjectionError::InvalidHit);
            }
            Ok(json!({
                "id": required_text(message, "id")?,
                "role": required_text(message, "role")?,
                "content": text_content(message.get("content")),
                "createdAt": required_text(message, "createdAt")?
            }))
        })
        .collect()
}

fn required_text<'a>(value: &'a Value, field: &str) -> Result<&'a str, ProjectionError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or(ProjectionError::InvalidHit)
}

fn text_content(content: Option<&Value>) -> &str {
    match content {
        Some(Value::String(text)) => text,
        Some(Value::Object(content)) => content
            .get("parts")
            .and_then(Value::as_array)
            .and_then(|parts| {
                parts.iter().find_map(|part| {
                    (part.get("type").and_then(Value::as_str) == Some("text"))
                        .then(|| part.get("text").and_then(Value::as_str))
                        .flatten()
                })
            })
            .unwrap_or_default(),
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(pairs: &[(&str, &str)]) -> Result<SearchRequest, InvalidSearchRequest> {
        SearchRequest::parse(pairs.iter().copied())
    }

    #[test]
    fn parses_required_fields_and_defaults_with_bounds() {
        let parsed = request(&[
            ("agentId", "agent"),
            ("resourceId", "resource"),
            ("searchQuery", "  refund status  "),
        ])
        .expect("valid request");
        assert_eq!(parsed.agent_id, "agent");
        assert_eq!(parsed.resource_id, "resource");
        assert_eq!(parsed.query, "  refund status  ");
        assert_eq!(parsed.limit, DEFAULT_LIMIT);
        assert_eq!(parsed.thread_id, None);
        assert_eq!(
            request(&[
                ("agentId", "agent"),
                ("resourceId", "resource"),
                ("searchQuery", "q"),
                ("limit", "101"),
            ])
            .err(),
            Some(InvalidSearchRequest { field: "limit" })
        );
        let zero = request(&[
            ("agentId", "agent"),
            ("resourceId", "resource"),
            ("searchQuery", "q"),
            ("limit", "0"),
        ])
        .expect("zero limit is accepted by number schema");
        let invalid_hit = json!({});
        let response = project_response(
            &zero,
            &[AuthorizedNativeHit {
                message: &invalid_hit,
                thread: None,
                context: None,
                score: None,
            }],
            SearchMode {
                scope: SearchScope::Resource,
                search_type: SearchType::Text,
            },
        )
        .expect("zero limit must avoid unnecessary projection");
        assert_eq!(response["results"], json!([]));
        assert_eq!(
            request(&[
                ("agentId", "agent"),
                ("resourceId", "resource"),
                ("searchQuery", "q"),
                ("limit", "999999999999999999999999999999"),
            ])
            .err(),
            Some(InvalidSearchRequest { field: "limit" })
        );
    }

    #[test]
    fn rejects_ambiguous_unknown_and_unbounded_query_inputs() {
        assert_eq!(
            request(&[("agentId", "a"), ("agentId", "b")]).err(),
            Some(InvalidSearchRequest { field: "query" })
        );
        assert_eq!(
            request(&[("agentId", "a"), ("unknown", "x")]).err(),
            Some(InvalidSearchRequest { field: "query" })
        );
        assert_eq!(
            request(&[("agentId", "a"), ("resourceId", "r")]).err(),
            Some(InvalidSearchRequest {
                field: "searchQuery"
            })
        );
        assert_eq!(
            request(&[("agentId", "a".repeat(MAX_ID_BYTES + 1).as_str())]).err(),
            Some(InvalidSearchRequest { field: "agentId" })
        );
    }

    #[test]
    fn request_memory_options_override_only_supported_semantic_settings() {
        let configured = SearchMode {
            scope: SearchScope::Resource,
            search_type: SearchType::Text,
        };
        let disabled = request(&[
            ("agentId", "agent"),
            ("resourceId", "resource"),
            ("searchQuery", "q"),
            ("memoryConfig", r#"{"semanticRecall":false}"#),
        ])
        .expect("valid request");
        assert_eq!(
            disabled.resolve_mode(configured),
            SearchMode {
                scope: SearchScope::Resource,
                search_type: SearchType::Text,
            }
        );
        let enabled = request(&[
            ("agentId", "agent"),
            ("resourceId", "resource"),
            ("searchQuery", "q"),
            (
                "memoryConfig",
                r#"{"semanticRecall":{"scope":"thread","topK":3}}"#,
            ),
        ])
        .expect("valid request");
        assert_eq!(
            enabled.resolve_mode(configured),
            SearchMode {
                scope: SearchScope::Thread,
                search_type: SearchType::Semantic,
            }
        );
    }

    #[test]
    fn accepts_only_bounded_semantic_recall_overrides() {
        let parsed = request(&[
            ("agentId", "agent"),
            ("resourceId", "resource"),
            ("searchQuery", "refund"),
            (
                "memoryConfig",
                r#"{"semanticRecall":{"topK":8,"messageRange":{"before":2,"after":3},"scope":"thread","threshold":0.25}}"#,
            ),
        ])
        .expect("supported config");
        assert_eq!(
            parsed.memory_config.semantic_recall,
            Some(SemanticRecallOverride::Enabled(SemanticRecallOptions {
                top_k: Some(8),
                message_range: Some(MessageRange {
                    before: 2,
                    after: 3
                }),
                scope: Some(SearchScope::Thread),
                threshold: Some(0.25)
            }))
        );
    }

    #[test]
    fn rejects_invalid_memory_config_and_authority_is_never_exposed() {
        for config in [
            "[]",
            r#"{"semanticRecall":{"scope":"unbounded"}}"#,
            r#"{"semanticRecall":{"topK":101}}"#,
            r#"{"semanticRecall":{"messageRange":{"before":21,"after":1}}}"#,
            r#"{"semanticRecall":{"threshold":1.1}}"#,
        ] {
            assert_eq!(
                request(&[
                    ("agentId", "agent"),
                    ("resourceId", "resource"),
                    ("searchQuery", "q"),
                    ("memoryConfig", config),
                ])
                .err(),
                Some(InvalidSearchRequest {
                    field: "memoryConfig"
                })
            );
        }
        let opaque = request(&[
            ("agentId", "agent"),
            ("resourceId", "resource"),
            ("searchQuery", "q"),
            (
                "memoryConfig",
                r#"{"semanticRecall":{"scope":"thread","indexName":"caller-index","model":"caller-model"},"embedder":"caller","vector":"caller","indexName":"caller"}"#,
            ),
        ])
        .expect("unrecognized authority options are discarded");
        let supported = request(&[
            ("agentId", "agent"),
            ("resourceId", "resource"),
            ("searchQuery", "q"),
            ("memoryConfig", r#"{"semanticRecall":{"scope":"thread"}}"#),
        ])
        .expect("supported scope override");
        assert_eq!(opaque.memory_config, supported.memory_config);
        let opaque_top_level = request(&[
            ("agentId", "agent"),
            ("resourceId", "resource"),
            ("searchQuery", "q"),
            (
                "memoryConfig",
                r#"{"embedder":"caller","vector":"caller","indexName":"caller","semanticRecall":{"scope":"thread"}}"#,
            ),
        ])
        .expect("top-level authority selectors are ignored");
        assert_eq!(opaque_top_level.memory_config, supported.memory_config);
    }

    #[test]
    fn projects_canonical_message_text_context_and_newest_first() {
        let req = request(&[
            ("agentId", "agent"),
            ("resourceId", "resource"),
            ("searchQuery", "refund"),
            ("limit", "1"),
        ])
        .expect("valid request");
        let old = json!({
            "id":"old", "role":"user", "content":"older", "createdAt":"2026-01-01T00:00:00.000Z", "threadId":"thread", "resourceId":"resource"
        });
        let newest = json!({
            "id":"newest", "role":"assistant",
            "content":{"format":2,"parts":[{"type":"image"},{"type":"text","text":"canonical answer"}]},
            "createdAt":"2026-01-03T00:00:00.000Z", "threadId":"thread", "resourceId":"resource"
        });
        let context = json!({
            "id":"before", "role":"user", "content":{"parts":[{"type":"text","text":"earlier context"}]}, "createdAt":"2026-01-02T00:00:00.000Z", "threadId":"thread", "resourceId":"resource"
        });
        let expected_response = json!({
            "results":[{
                "id":"newest",
                "role":"assistant",
                "content":"canonical answer",
                "createdAt":"2026-01-03T00:00:00.000Z",
                "threadId":"thread",
                "threadTitle":"A real thread",
                "score":0.91,
                "context":{
                    "before":[{
                        "id":"before",
                        "role":"user",
                        "content":"earlier context",
                        "createdAt":"2026-01-02T00:00:00.000Z"
                    }],
                    "after":[]
                }
            }],
            "count":1,
            "query":"refund"
        });
        let thread = json!({"id":"thread","resourceId":"resource","title":"A real thread"});
        let response = project_response(
            &req,
            &[
                AuthorizedNativeHit {
                    message: &old,
                    thread: Some(&thread),
                    context: None,
                    score: None,
                },
                AuthorizedNativeHit {
                    message: &newest,
                    thread: Some(&thread),
                    context: Some(MessageWindow {
                        before: std::slice::from_ref(&context),
                        after: &[],
                    }),
                    score: Some(0.91),
                },
            ],
            SearchMode {
                scope: SearchScope::Resource,
                search_type: SearchType::Semantic,
            },
        )
        .expect("valid canonical hits");
        let expected_response = json!({
            "results": expected_response["results"],
            "count": expected_response["count"],
            "query": expected_response["query"],
            "searchScope": "resource",
            "searchType": "semantic"
        });
        assert_eq!(response, expected_response);
    }

    #[test]
    fn uses_thread_id_for_title_fallback_and_rejects_noncanonical_hits() {
        let req = request(&[
            ("agentId", "agent"),
            ("resourceId", "resource"),
            ("threadId", "requested-thread"),
            ("searchQuery", "q"),
        ])
        .expect("valid request");
        let message = json!({
            "id":"m", "role":"user", "content":{"parts":[]}, "createdAt":"2026-01-01T00:00:00.000Z", "resourceId":"resource"
        });
        let thread = json!({"id":"requested-thread","resourceId":"resource"});
        let response = project_response(
            &req,
            &[AuthorizedNativeHit {
                message: &message,
                thread: Some(&thread),
                context: None,
                score: None,
            }],
            SearchMode {
                scope: SearchScope::Thread,
                search_type: SearchType::Text,
            },
        )
        .expect("thread fallback");
        assert_eq!(response["results"][0]["threadId"], "requested-thread");
        assert_eq!(response["results"][0]["threadTitle"], "requested-thread");
        assert_eq!(
            response
                .as_object()
                .expect("object response")
                .keys()
                .count(),
            5
        );
        let invalid = json!({"id":"missing-created-at","role":"user","content":"q"});
        let another_thread = json!({
            "id":"m2", "role":"user", "content":"q", "createdAt":"2026-01-01T00:00:00.000Z", "threadId":"other-thread", "resourceId":"resource"
        });
        let wrong_thread = json!({"id":"wrong-thread","resourceId":"resource","title":"wrong"});
        assert_eq!(
            project_response(
                &req,
                &[AuthorizedNativeHit {
                    message: &message,
                    thread: Some(&wrong_thread),
                    context: None,
                    score: None,
                }],
                SearchMode {
                    scope: SearchScope::Thread,
                    search_type: SearchType::Semantic,
                }
            )
            .err(),
            Some(ProjectionError::InvalidHit)
        );
        assert_eq!(
            project_response(
                &req,
                &[AuthorizedNativeHit {
                    message: &another_thread,
                    thread: None,
                    context: None,
                    score: None,
                }],
                SearchMode {
                    scope: SearchScope::Thread,
                    search_type: SearchType::Semantic,
                }
            )
            .err(),
            Some(ProjectionError::InvalidHit)
        );
        assert_eq!(
            project_response(
                &req,
                &[AuthorizedNativeHit {
                    message: &invalid,
                    thread: None,
                    context: None,
                    score: None,
                }],
                SearchMode {
                    scope: SearchScope::Thread,
                    search_type: SearchType::Semantic,
                }
            )
            .err(),
            Some(ProjectionError::InvalidHit)
        );
    }
}
