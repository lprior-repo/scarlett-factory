use axum::http::HeaderMap;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{TextFormat, body_issue, unsupported};

const MAX_INPUT_MESSAGES: usize = 128;
pub(super) const MAX_HISTORY_ROWS: usize = MAX_INPUT_MESSAGES + 1;
pub(super) const MAX_HISTORY_BYTES: usize = super::record::MAX_ANCHOR_BYTES as usize;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum HistoryError {
    #[error("Responses history exceeds the row limit")]
    TooManyRows,
    #[error("Responses history exceeds the byte limit")]
    TooManyBytes,
    #[error("Invalid native Responses history row at index {index}")]
    MalformedRow { index: usize },
}

pub(super) struct Create<'a> {
    pub agent_id: &'a str,
    pub model: Option<&'a str>,
    pub instructions: Option<&'a str>,
    pub request_context: Option<&'a Value>,
    pub messages: Vec<Value>,
    pub store: bool,
    pub text: Option<Value>,
    pub text_format: Option<TextFormat>,
}

impl<'a> Create<'a> {
    pub(super) fn parse(body: &'a Map<String, Value>, headers: &HeaderMap) -> Result<Self, Response> {
        let messages = messages(body.get("input")).ok_or_else(|| body_issue(headers, "input", "Invalid input"))?;
        let agent_id = string(body, "agent_id", headers)?;
        let model = string(body, "model", headers)?;
        let instructions = match body.get("instructions") {
            None => None,
            Some(Value::String(text)) if !text.is_empty() => Some(text.as_str()),
            Some(Value::String(_)) => return Err(unsupported(headers, "empty instructions override")),
            Some(_) => return Err(body_issue(headers, "instructions", "Expected a string")),
        };
        let stream = flag(body, "stream", headers)?;
        let store = flag(body, "store", headers)?;
        let (text, text_format) = match body.get("text") {
            None => (None, None),
            Some(text) => {
                let text_obj = text.as_object().ok_or_else(|| body_issue(headers, "text", "Expected an object"))?;
                let format = text_obj.get("format").ok_or_else(|| body_issue(headers, "text.format", "Required"))?;
                let format_obj = format.as_object().ok_or_else(|| body_issue(headers, "text.format", "Expected an object"))?;
                let kind = format_obj.get("type").and_then(Value::as_str).ok_or_else(|| body_issue(headers, "text.format.type", "Expected \"json_object\" or \"json_schema\""))?;
                match kind {
                    "json_object" => (Some(json!({"format":{"type":kind}})), Some(TextFormat::JsonObject)),
                    "json_schema" => {
                        let name = format_obj.get("name").and_then(Value::as_str)
                            .ok_or_else(|| body_issue(headers, "text.format.name", "Expected a string"))?;
                        let description = match format_obj.get("description") {
                            None => None,
                            Some(Value::String(description)) => Some(description.as_str()),
                            Some(_) => return Err(body_issue(headers, "text.format.description", "Expected a string")),
                        };
                        let schema = format_obj.get("schema").ok_or_else(|| body_issue(headers, "text.format.schema", "Required"))?;
                        if !schema.is_object() {
                            return Err(body_issue(headers, "text.format.schema", "Expected an object"));
                        }
                        let strict = match format_obj.get("strict") {
                            None => None,
                            Some(Value::Bool(strict)) => Some(*strict),
                            Some(_) => return Err(body_issue(headers, "text.format.strict", "Expected a boolean")),
                        };
                        let prepared = super::schema::prepare(schema)
                            .map_err(|message| body_issue(headers, "text.format.schema", &message))?;
                        let wire_strict = if strict == Some(false) { false } else { prepared.strict };
                        let wire_schema = if wire_strict { prepared.schema.clone() } else { schema.clone() };
                        let mut stored = json!({"type":kind,"name":name});
                        if let Some(description) = description {
                            stored["description"] = json!(description);
                        }
                        stored["schema"] = schema.clone();
                        if let Some(strict) = strict {
                            stored["strict"] = json!(strict);
                        }
                        (Some(json!({"format":stored})), Some(TextFormat::JsonSchema {
                            schema: wire_schema, strict: wire_strict, name: name.to_owned(),
                            description: description.map(str::to_owned),
                        }))
                    }
                    _ => return Err(body_issue(headers, "text.format.type", "Expected \"json_object\" or \"json_schema\"")),
                }
            }
        };
        let previous = string(body, "previous_response_id", headers)?;
        let conversation = string(body, "conversation_id", headers)?;
        if agent_id.is_none() && previous.is_none() {
            return Err(body_issue(headers, "root", "agent_id is required unless previous_response_id is provided"));
        }
        if stream {
            return Err(unsupported(headers, "stream"));
        }
        if previous.is_some() {
            return Err(unsupported(headers, "previous_response_id"));
        }
        if conversation.is_some() {
            return Err(unsupported(headers, "conversation_id"));
        }
        let request_context = body.get("requestContext");
        if request_context.is_some_and(|context| !context.is_object()) {
            return Err(body_issue(headers, "requestContext", "Expected an object"));
        }
        if let Some(field) = body.keys().find(|field| !matches!(field.as_str(), "agent_id" | "input" | "model" | "instructions" | "stream" | "store" | "text" | "requestContext")) {
            return Err(unsupported(headers, field));
        }
        let agent_id = agent_id.ok_or_else(|| body_issue(headers, "root", "agent_id is required"))?;
        Ok(Self { agent_id, model, instructions, request_context, messages, store, text, text_format })
    }

    pub(super) fn execution(&self) -> Value {
        self.execution_input(self.messages.clone())
    }

    pub(super) fn execution_with_history(
        &self,
        history: Vec<(String, String)>,
    ) -> Result<Value, HistoryError> {
        if history.len() > MAX_HISTORY_ROWS {
            return Err(HistoryError::TooManyRows);
        }
        history
            .iter()
            .try_fold(MAX_HISTORY_BYTES, |remaining, (role, content)| {
                remaining.checked_sub(role.len())?.checked_sub(content.len())
            })
            .ok_or(HistoryError::TooManyBytes)?;

        let mut messages = Vec::with_capacity(history.len() + self.messages.len());
        for (index, (role, content)) in history.into_iter().enumerate() {
            let message = history_message(&role, &content)
                .ok_or(HistoryError::MalformedRow { index })?;
            messages.push(message);
        }
        messages.extend_from_slice(&self.messages);
        Ok(self.execution_input(messages))
    }

    fn execution_input(&self, messages: Vec<Value>) -> Value {
        let mut input = Map::new();
        input.insert("messages".to_owned(), Value::Array(messages));
        if let Some(instructions) = self.instructions {
            input.insert("instructions".to_owned(), Value::String(instructions.to_owned()));
        }
        Value::Object(input)
    }
}

fn string<'a>(
    body: &'a Map<String, Value>,
    field: &str,
    headers: &HeaderMap,
) -> Result<Option<&'a str>, Response> {
    match body.get(field) {
        None => Ok(None),
        Some(Value::String(text)) if !text.trim().is_empty() => Ok(Some(text)),
        Some(_) => Err(body_issue(headers, field, "Expected a nonempty string")),
    }
}

fn flag(body: &Map<String, Value>, field: &str, headers: &HeaderMap) -> Result<bool, Response> {
    match body.get(field) {
        None => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(body_issue(headers, field, "Expected a boolean")),
    }
}

fn messages(input: Option<&Value>) -> Option<Vec<Value>> {
    match input? {
        Value::String(text) if !text.is_empty() => Some(vec![text_message("user", text.clone())]),
        Value::Array(items) if (1..=MAX_INPUT_MESSAGES).contains(&items.len()) => {
            items.iter().map(message).collect()
        }
        _ => None,
    }
}

fn message(input: &Value) -> Option<Value> {
    let fields = input.as_object()?;
    if fields.keys().any(|key| !matches!(key.as_str(), "role" | "content")) {
        return None;
    }
    let role = match fields.get("role")?.as_str()? {
        "system" | "developer" => "system",
        role => dialogue_role(role)?,
    };
    let content = match fields.get("content")? {
        Value::String(content) if !content.is_empty() => content.clone(),
        Value::Array(parts) => joined_text(parts)?,
        _ => return None,
    };
    Some(text_message(role, content))
}

fn dialogue_role(role: &str) -> Option<&str> {
    match role {
        "user" | "assistant" => Some(role),
        _ => None,
    }
}

#[derive(Deserialize)]
struct HistoryContent {
    format: u8,
    parts: Vec<Value>,
}

fn history_message(role: &str, content: &str) -> Option<Value> {
    let role = dialogue_role(role)?;
    if !content.trim_ascii_start().starts_with('{') {
        return None;
    }
    let content: HistoryContent = serde_json::from_str(content).ok()?;
    if content.format != 2 {
        return None;
    }
    Some(text_message(role, joined_text(&content.parts)?))
}

fn text_message(role: &str, content: String) -> Value {
    Value::Object(Map::from_iter([
        ("role".to_owned(), Value::String(role.to_owned())),
        ("content".to_owned(), Value::String(content)),
    ]))
}

fn joined_text(parts: &[Value]) -> Option<String> {
    let content = parts.iter().try_fold(String::new(), |mut content, part| {
        content.push_str(text_part(part)?);
        Some(content)
    })?;
    (!content.is_empty()).then_some(content)
}

fn text_part(part: &Value) -> Option<&str> {
    let fields = part.as_object()?;
    if fields.len() != 2 || !matches!(fields.get("type")?.as_str()?, "input_text" | "text" | "output_text") {
        return None;
    }
    fields.get("text")?.as_str()
}

#[cfg(test)]
mod history_tests {
    use super::{Create, HistoryError, MAX_HISTORY_BYTES, MAX_HISTORY_ROWS};
    use axum::http::HeaderMap;
    use serde_json::{Value, json};

    fn create(body: &Value) -> Create<'_> {
        Create::parse(body.as_object().expect("object body"), &HeaderMap::new())
            .expect("valid request")
    }

    fn row(role: &str, content: &str) -> (String, String) {
        (role.to_owned(), content.to_owned())
    }

    const USER_TEXT: &str = r#"{"format":2,"parts":[{"type":"text","text":"earlier question"}]}"#;

    #[test]
    fn preserves_caller_chronology_then_appends_normalized_input() {
        let body = json!({
            "agent_id":"agent", "instructions":"Keep it brief.",
            "input":[{"role":"user","content":[{"type":"input_text","text":"new "},{"type":"text","text":"question"}]}]
        });
        let assistant = r#"{"format":2,"parts":[{"type":"text","text":"earlier "},{"type":"text","text":"answer"}],"metadata":{"mastra":{"response":{"previous_response_id":"msg_local"}}}}"#;
        let follow_up = r#"{"format":2,"parts":[{"type":"text","text":"clarification"}]}"#;
        let actual = create(&body)
            .execution_with_history(vec![
                row("user", USER_TEXT),
                row("assistant", assistant),
                row("user", follow_up),
                row("user", follow_up),
            ])
            .expect("valid history");
        assert_eq!(
            actual,
            json!({"instructions":"Keep it brief.","messages":[
                {"role":"user","content":"earlier question"},
                {"role":"assistant","content":"earlier answer"},
                {"role":"user","content":"clarification"},
                {"role":"user","content":"clarification"},
                {"role":"user","content":"new question"}
            ]}),
        );
    }

    #[test]
    fn empty_history_uses_the_existing_execution_envelope() {
        let body = json!({"agent_id":"agent", "input":"continue"});
        let request = create(&body);
        assert_eq!(
            request.execution_with_history(Vec::new()),
            Ok(request.execution()),
        );
    }

    #[test]
    fn rejects_malformed_history_without_dropping_rows() {
        let body = json!({"agent_id":"agent", "input":"continue"});
        let request = create(&body);
        for (role, content) in [
            ("developer", USER_TEXT),
            ("tool", USER_TEXT),
            ("user", "not JSON"),
            ("user", r#""legacy text""#),
            ("user", r#"[2,[{"type":"text","text":"not a v2 object"}]]"#),
            ("user", r#"{"format":1,"parts":[{"type":"text","text":"wrong format"}]}"#),
            ("user", r#"{"format":2,"parts":"not an array"}"#),
            ("user", r#"{"format":2,"parts":[]}"#),
            ("user", r#"{"format":1,"format":2,"parts":[{"type":"text","text":"duplicate format"}]}"#),
            ("user", r#"{"format":2,"parts":[{"type":"text","text":""}]}"#),
            ("user", r#"{"format":2,"parts":[{"type":"text","text":42}]}"#),
            ("assistant", r#"{"format":2,"parts":[{"type":"text","text":"valid prefix"},{"type":"tool-invocation"}]}"#),
        ] {
            assert_eq!(
                request.execution_with_history(vec![row("user", USER_TEXT), row(role, content)]),
                Err(HistoryError::MalformedRow { index: 1 }),
                "role={role}, content={content}",
            );
        }
    }

    #[test]
    fn enforces_history_row_limit_separately_from_new_input() {
        let body = json!({"agent_id":"agent", "input":"continue"});
        let request = create(&body);
        let mut history = vec![row("user", USER_TEXT); MAX_HISTORY_ROWS];
        let accepted = request
            .execution_with_history(history.clone())
            .expect("at row limit");
        assert_eq!(
            accepted["messages"][MAX_HISTORY_ROWS],
            json!({"role":"user","content":"continue"}),
        );
        history.push(row("user", USER_TEXT));
        assert_eq!(
            request.execution_with_history(history),
            Err(HistoryError::TooManyRows),
        );
    }

    #[test]
    fn rejects_over_budget_history_before_decoding() {
        let body = json!({"agent_id":"agent", "input":"continue"});
        let request = create(&body);
        let mut first = row("user", USER_TEXT);
        let second = row("user", USER_TEXT);
        let padding =
            MAX_HISTORY_BYTES - first.0.len() - first.1.len() - second.0.len() - second.1.len();
        first.1.extend(std::iter::repeat_n(' ', padding));
        assert!(
            request
                .execution_with_history(vec![first.clone(), second.clone()])
                .is_ok()
        );
        first.1.push('!');
        assert_eq!(
            request.execution_with_history(vec![first, second]),
            Err(HistoryError::TooManyBytes),
        );
    }
}
