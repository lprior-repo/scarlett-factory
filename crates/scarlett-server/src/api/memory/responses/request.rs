use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::{TextFormat, body_issue};

pub(super) struct Create<'a> {
    pub agent_id: Option<&'a str>,
    pub previous_response_id: Option<&'a str>,
    pub conversation_id: Option<&'a str>,
    pub model: Option<&'a str>,
    pub instructions: Option<&'a str>,
    pub request_context: Option<&'a Value>,
    pub messages: Vec<Value>,
    pub store: bool,
    pub stream: bool,
    pub text: Option<Value>,
    pub text_format: Option<TextFormat>,
}

impl<'a> Create<'a> {
    pub(super) fn parse(
        body: &'a Map<String, Value>,
        headers: &HeaderMap,
    ) -> Result<Self, Response> {
        let messages = messages(body.get("input"))
            .ok_or_else(|| body_issue(headers, "input", "Invalid input"))?;
        let agent_id = required_string(body, "agent_id", headers)?;
        let model = string(body, "model", headers)?;
        let instructions = match body.get("instructions") {
            None => None,
            Some(Value::String(text)) => Some(text.as_str()),
            Some(_) => return Err(body_issue(headers, "instructions", "Expected a string")),
        };
        let stream = flag(body, "stream", headers)?;
        let store = flag(body, "store", headers)?;
        let (text, text_format) =
            match body.get("text") {
                None => (None, None),
                Some(text) => {
                    let text_obj = text
                        .as_object()
                        .ok_or_else(|| body_issue(headers, "text", "Expected an object"))?;
                    let format = text_obj
                        .get("format")
                        .ok_or_else(|| body_issue(headers, "text.format", "Required"))?;
                    let format_obj = format
                        .as_object()
                        .ok_or_else(|| body_issue(headers, "text.format", "Expected an object"))?;
                    let kind = format_obj
                        .get("type")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            body_issue(
                                headers,
                                "text.format.type",
                                "Expected \"json_object\" or \"json_schema\"",
                            )
                        })?;
                    match kind {
                        "json_object" => (
                            Some(json!({"format":{"type":kind}})),
                            Some(TextFormat::JsonObject),
                        ),
                        "json_schema" => {
                            let name = format_obj.get("name").and_then(Value::as_str).ok_or_else(
                                || body_issue(headers, "text.format.name", "Expected a string"),
                            )?;
                            let description = match format_obj.get("description") {
                                None => None,
                                Some(Value::String(description)) => Some(description.as_str()),
                                Some(_) => {
                                    return Err(body_issue(
                                        headers,
                                        "text.format.description",
                                        "Expected a string",
                                    ));
                                }
                            };
                            let schema = format_obj.get("schema").ok_or_else(|| {
                                body_issue(headers, "text.format.schema", "Required")
                            })?;
                            if !schema.is_object() {
                                return Err(body_issue(
                                    headers,
                                    "text.format.schema",
                                    "Expected an object",
                                ));
                            }
                            let strict = match format_obj.get("strict") {
                                None => None,
                                Some(Value::Bool(strict)) => Some(*strict),
                                Some(_) => {
                                    return Err(body_issue(
                                        headers,
                                        "text.format.strict",
                                        "Expected a boolean",
                                    ));
                                }
                            };
                            let prepared = super::schema::prepare(schema).map_err(|message| {
                                body_issue(headers, "text.format.schema", &message)
                            })?;
                            let wire_strict = if strict == Some(false) {
                                false
                            } else {
                                prepared.strict
                            };
                            let wire_schema = if wire_strict {
                                prepared.schema.clone()
                            } else {
                                schema.clone()
                            };
                            let mut stored = json!({"type":kind,"name":name});
                            if let Some(description) = description {
                                stored["description"] = json!(description);
                            }
                            stored["schema"] = schema.clone();
                            if let Some(strict) = strict {
                                stored["strict"] = json!(strict);
                            }
                            (
                                Some(json!({"format":stored})),
                                Some(TextFormat::JsonSchema {
                                    schema: wire_schema,
                                    strict: wire_strict,
                                    name: name.to_owned(),
                                    description: description.map(str::to_owned),
                                }),
                            )
                        }
                        _ => {
                            return Err(body_issue(
                                headers,
                                "text.format.type",
                                "Expected \"json_object\" or \"json_schema\"",
                            ));
                        }
                    }
                }
            };
        let previous = required_string(body, "previous_response_id", headers)?;
        let conversation = string(body, "conversation_id", headers)?;
        if agent_id.is_none() && previous.is_none() {
            return Err(body_issue(
                headers,
                "root",
                "agent_id is required unless previous_response_id is provided",
            ));
        }
        let request_context = body.get("requestContext");
        Ok(Self {
            agent_id,
            previous_response_id: previous,
            conversation_id: conversation,
            model,
            instructions,
            request_context,
            messages,
            store,
            stream,
            text,
            text_format,
        })
    }

    pub(super) fn execution(&mut self, mut history: Vec<Value>) -> Value {
        if self.store {
            history.extend(self.messages.iter().cloned());
        } else {
            history.append(&mut self.messages);
        }
        let mut input = Map::new();
        input.insert("messages".to_owned(), Value::Array(history));
        if let Some(instructions) = self.instructions {
            input.insert("instructions".to_owned(), json!(instructions));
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
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(body_issue(headers, field, "Expected a string")),
    }
}

fn required_string<'a>(
    body: &'a Map<String, Value>,
    field: &str,
    headers: &HeaderMap,
) -> Result<Option<&'a str>, Response> {
    match string(body, field, headers)? {
        Some("") => Err(body_issue(
            headers,
            field,
            "String must contain at least 1 character(s)",
        )),
        value => Ok(value),
    }
}

fn flag(body: &Map<String, Value>, field: &str, headers: &HeaderMap) -> Result<bool, Response> {
    match body.get(field) {
        None => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(body_issue(headers, field, "Expected a boolean")),
    }
}

pub(super) fn messages(input: Option<&Value>) -> Option<Vec<Value>> {
    match input? {
        Value::String(text) => Some(vec![json!({"role":"user", "content":text})]),
        Value::Array(items) => items.iter().map(message).collect(),
        _ => None,
    }
}

fn message(input: &Value) -> Option<Value> {
    let fields = input.as_object()?;
    let role = match fields.get("role")?.as_str()? {
        "system" | "developer" => "system",
        role @ ("user" | "assistant") => role,
        _ => return None,
    };
    let content = match fields.get("content")? {
        Value::String(content) => {
            return Some(json!({"role":role, "content":content}));
        }
        Value::Array(parts) => parts.iter().try_fold(String::new(), |mut content, part| {
            content.push_str(text_part(part)?);
            Some(content)
        })?,
        _ => return None,
    };
    Some(json!({"role":role, "content":content}))
}

fn text_part(part: &Value) -> Option<&str> {
    let fields = part.as_object()?;
    if !matches!(
        fields.get("type")?.as_str()?,
        "input_text" | "text" | "output_text"
    ) {
        return None;
    }
    fields.get("text")?.as_str()
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderMap;
    use serde_json::{Map, Value, json};

    fn parse<'a>(
        body: &'a Map<String, Value>,
    ) -> Result<super::Create<'a>, axum::response::Response> {
        super::Create::parse(body, &HeaderMap::new())
    }

    #[test]
    fn accepts_passthrough_fields_empty_strings_and_message_arrays() {
        let body = json!({
            "agent_id":"agent","input":[],"instructions":"","conversation_id":"",
            "providerOptions":{"openai":{"x":1}},"temperature":0,"unknown":true
        });
        let input =
            parse(body.as_object().expect("request object")).expect("upstream passthrough request");
        assert!(input.messages.is_empty());
        assert_eq!(input.instructions, Some(""));
        assert_eq!(input.conversation_id, Some(""));

        let body = json!({
            "agent_id":"agent",
            "input":[{"role":"user","content":"","ignored":true}],
            "requestContext":{"anything":true}
        });
        let input =
            parse(body.as_object().expect("request object")).expect("empty message content");
        assert_eq!(input.messages, vec![json!({"role":"user","content":""})]);
    }

    #[test]
    fn accepts_more_than_the_old_message_cap_and_strips_part_fields() {
        let messages = (0..129)
            .map(|index| {
                json!({"role":"user","content":[{
                    "type":"input_text","text":index.to_string(),"ignored":true
                }]})
            })
            .collect::<Vec<_>>();
        let body = json!({"agent_id":"agent","input":messages});
        let input = parse(body.as_object().expect("request object"))
            .expect("body limit is the request bound");
        assert_eq!(input.messages.len(), 129);
        assert_eq!(input.messages[128]["content"], "128");
    }

    #[test]
    fn rejects_only_schema_invalid_required_values() {
        for body in [
            json!({"input":"hi"}),
            json!({"agent_id":"","input":"hi"}),
            json!({"agent_id":"agent","input":null}),
            json!({
                "agent_id":"agent","input":[{"role":"user","content":[{"type":"input_text","text":1}]}]
            }),
        ] {
            assert!(parse(body.as_object().expect("request object")).is_err());
        }
    }
}
