use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::turn::FactoryError;
use crate::turn::provider::WireRequest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConversionOptions {
    pub is_reasoning_model: bool,
    pub has_previous_response_id: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Converted {
    pub input: Vec<Value>,
    pub warnings: Vec<String>,
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    static NULL: Value = Value::Null;
    match value.get(key) {
        Some(value) => value,
        None => &NULL,
    }
}

pub fn convert_prompt<'a>(
    prompt: &'a [Value],
    options: ConversionOptions,
) -> Result<Converted, FactoryError> {
    let mut state = State::new(prompt, options);
    for message in prompt {
        match field(message, "role").as_str() {
            Some("user") => state.out.input.push(user_message(message)?),
            Some("assistant") => state.assistant_message(message)?,
            Some("tool") => state.tool_message(message)?,
            Some(role) => {
                return Err(FactoryError::new(format!(
                    "unsupported prompt role for responses continuation: {role}"
                )));
            }
            None => return Err(FactoryError::new("prompt message has no role")),
        }
    }
    Ok(state.out)
}

struct State<'a> {
    options: ConversionOptions,
    groups: HashMap<&'a str, ParallelGroup<'a>>,
    emitted_calls: HashSet<&'a str>,
    emitted_results: HashSet<&'a str>,
    out: Converted,
}

struct ParallelGroup<'a> {
    meta: ParallelMeta<'a>,
    results: Vec<&'a Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParallelMeta<'a> {
    item_id: &'a str,
    tool_call_id: &'a str,
    tool_name: &'a str,
    input: &'a str,
    index: u64,
    count: u64,
}

impl<'a> ParallelMeta<'a> {
    fn from_part(part: &'a Value) -> Option<Self> {
        let meta = field(
            field(field(part, "providerOptions"), "openai"),
            "parallelToolCall",
        );
        let text = |key: &str| field(meta, key).as_str();
        let index = field(meta, "index").as_u64()?;
        let count = field(meta, "count").as_u64()?;
        if count <= index {
            return None;
        }
        Some(Self {
            item_id: text("itemId")?,
            tool_call_id: text("toolCallId")?,
            tool_name: text("toolName")?,
            input: text("input")?,
            index,
            count,
        })
    }

    fn same_group(&self, other: &Self) -> bool {
        self.item_id == other.item_id
            && self.tool_call_id == other.tool_call_id
            && self.tool_name == other.tool_name
            && self.input == other.input
            && self.count == other.count
    }
}

impl<'a> State<'a> {
    fn new(prompt: &'a [Value], options: ConversionOptions) -> Self {
        let groups = if options.has_previous_response_id {
            complete_parallel_groups(prompt)
        } else {
            HashMap::new()
        };
        Self {
            options,
            groups,
            emitted_calls: HashSet::new(),
            emitted_results: HashSet::new(),
            out: Converted::default(),
        }
    }

    fn assistant_message(&mut self, message: &'a Value) -> Result<(), FactoryError> {
        let mut has_preceding_reasoning = false;
        let mut referenced_reasoning = HashSet::new();
        for part in parts_of(message)? {
            match field(part, "type").as_str() {
                Some("text") => {
                    let openai = field(field(part, "providerOptions"), "openai");
                    let item_id = field(openai, "itemId").as_str();
                    let can_reference = item_id.is_some()
                        && (!self.options.is_reasoning_model || has_preceding_reasoning);
                    if let (true, Some(id)) = (can_reference, item_id) {
                        self.out
                            .input
                            .push(json!({ "type": "item_reference", "id": id }));
                        continue;
                    }
                    let mut item = Map::new();
                    item.insert("role".to_owned(), json!("assistant"));
                    item.insert(
                        "content".to_owned(),
                        json!([{ "type": "output_text", "text": field(part, "text") }]),
                    );
                    if let Some(phase) = openai.get("phase").filter(|phase| !phase.is_null()) {
                        item.insert("phase".to_owned(), phase.clone());
                    }
                    self.out.input.push(Value::Object(item));
                }
                Some("reasoning") => {
                    has_preceding_reasoning = true;
                    self.reasoning_part(part, &mut referenced_reasoning);
                }
                Some("tool-call") => self.tool_call(part)?,
                _ => return Err(unsupported_part("assistant", part)),
            }
        }
        Ok(())
    }

    fn reasoning_part(&mut self, part: &'a Value, referenced: &mut HashSet<&'a str>) {
        let openai = field(field(part, "providerOptions"), "openai");
        if let Some(id) = field(openai, "itemId").as_str() {
            if !self.options.has_previous_response_id && referenced.insert(id) {
                self.out
                    .input
                    .push(json!({ "type": "item_reference", "id": id }));
            }
            return;
        }
        match field(openai, "reasoningEncryptedContent").as_str() {
            Some(encrypted) => {
                let text = match field(part, "text").as_str() {
                    Some(text) => text,
                    None => "",
                };
                let summary = if text.is_empty() {
                    Vec::new()
                } else {
                    vec![json!({ "type": "summary_text", "text": text })]
                };
                self.out.input.push(json!({
                    "type": "reasoning",
                    "encrypted_content": encrypted,
                    "summary": summary,
                }));
            }
            None => self.out.warnings.push(format!(
                "Non-OpenAI reasoning parts are not supported. Skipping reasoning part: {part}."
            )),
        }
    }

    fn tool_call(&mut self, part: &'a Value) -> Result<(), FactoryError> {
        if let Some(group) = matching_group(&self.groups, part) {
            if self.emitted_calls.insert(group.meta.tool_call_id) {
                self.out.input.push(json!({
                    "type": "function_call",
                    "call_id": group.meta.tool_call_id,
                    "name": group.meta.tool_name,
                    "arguments": group.meta.input,
                }));
            }
            return Ok(());
        }
        if field(part, "providerExecuted").as_bool() == Some(true) {
            return Err(FactoryError::new(format!(
                "provider-executed tool call is not supported: {}",
                field(part, "toolName")
            )));
        }
        let openai = field(field(part, "providerOptions"), "openai");
        let mut item = Map::new();
        item.insert("type".to_owned(), json!("function_call"));
        item.insert("call_id".to_owned(), field(part, "toolCallId").clone());
        item.insert("name".to_owned(), field(part, "toolName").clone());
        let arguments = match part.get("input") {
            Some(input) => input.to_string(),
            None => "{}".to_owned(),
        };
        item.insert("arguments".to_owned(), json!(arguments));
        for key in ["async", "namespace"] {
            if !field(openai, key).is_null() {
                item.insert(key.to_owned(), field(openai, key).clone());
            }
        }
        self.out.input.push(Value::Object(item));
        Ok(())
    }

    fn tool_message(&mut self, message: &'a Value) -> Result<(), FactoryError> {
        for part in parts_of(message)? {
            if field(part, "type").as_str() != Some("tool-result") {
                return Err(unsupported_part("tool", part));
            }
            if let Some(group) = matching_group(&self.groups, part) {
                if self.emitted_results.insert(group.meta.tool_call_id) {
                    let item = group_output(&group.results, group.meta.tool_call_id)?;
                    self.out.input.push(item);
                }
                continue;
            }
            let output = field(part, "output");
            let approval_id = field(
                field(field(output, "providerOptions"), "openai"),
                "approvalId",
            );
            if field(output, "type").as_str() == Some("execution-denied") && !approval_id.is_null()
            {
                continue;
            }
            let breakpoint = scalar_breakpoint(output, field(part, "providerOptions"));
            self.out.input.push(json!({
                "type": "function_call_output",
                "call_id": field(part, "toolCallId"),
                "output": function_output(output, breakpoint)?,
            }));
        }
        Ok(())
    }
}

fn matching_group<'g, 'a>(
    groups: &'g HashMap<&'a str, ParallelGroup<'a>>,
    part: &'a Value,
) -> Option<&'g ParallelGroup<'a>> {
    let meta = ParallelMeta::from_part(part)?;
    groups
        .get(meta.tool_call_id)
        .filter(|group| meta.same_group(&group.meta))
}

fn complete_parallel_groups<'a>(prompt: &'a [Value]) -> HashMap<&'a str, ParallelGroup<'a>> {
    let mut pending: HashMap<&'a str, (ParallelMeta<'a>, HashMap<u64, &'a Value>, bool)> =
        HashMap::new();
    for message in prompt
        .iter()
        .filter(|m| field(m, "role").as_str() == Some("tool"))
    {
        let Some(parts) = field(message, "content").as_array() else {
            continue;
        };
        for part in parts
            .iter()
            .filter(|p| field(p, "type").as_str() == Some("tool-result"))
        {
            let Some(meta) = ParallelMeta::from_part(part) else {
                continue;
            };
            match pending.get_mut(meta.tool_call_id) {
                None => {
                    let index = meta.index;
                    let id = meta.tool_call_id;
                    pending.insert(id, (meta, HashMap::from([(index, part)]), false));
                }
                Some((first, results, invalid)) => {
                    if !first.same_group(&meta) || results.contains_key(&meta.index) {
                        *invalid = true;
                    } else {
                        results.insert(meta.index, part);
                    }
                }
            }
        }
    }
    pending
        .into_iter()
        .filter_map(|(id, (meta, mut results, invalid))| {
            let result_count = match u64::try_from(results.len()) {
                Ok(count) => count,
                Err(_) => return None,
            };
            if invalid || result_count != meta.count {
                return None;
            }
            let ordered = (0..meta.count)
                .map(|index| results.remove(&index))
                .collect::<Option<Vec<_>>>()?;
            Some((
                id,
                ParallelGroup {
                    meta,
                    results: ordered,
                },
            ))
        })
        .collect()
}

fn group_output<'a>(results: &[&'a Value], call_id: &str) -> Result<Value, FactoryError> {
    let mut texts = Vec::with_capacity(results.len());
    let mut breakpoints = Vec::with_capacity(results.len());
    for result in results {
        let output = field(*result, "output");
        let breakpoint = scalar_breakpoint(output, field(*result, "providerOptions"));
        let raw = match field(output, "type").as_str() {
            Some("text" | "error-text") => field(output, "value")
                .as_str()
                .ok_or_else(|| FactoryError::new("text tool output has no string value"))?
                .to_owned(),
            Some("execution-denied") => match field(output, "reason").as_str() {
                Some(reason) => reason.to_owned(),
                None => "Tool call execution denied.".to_owned(),
            },
            Some("json" | "error-json") => field(output, "value").to_string(),
            Some("content") => content_parts(output)?.to_string(),
            other => {
                return Err(FactoryError::new(format!(
                    "unsupported tool output type for responses continuation: {}",
                    match other {
                        Some(kind) => kind,
                        None => "untyped",
                    }
                )));
            }
        };
        texts.push(raw);
        breakpoints.push(breakpoint);
    }
    let output = if breakpoints.iter().any(Option::is_some) {
        Value::Array(
            texts
                .into_iter()
                .zip(breakpoints)
                .enumerate()
                .map(|(index, (text, breakpoint))| {
                    let text = if index == 0 {
                        text
                    } else {
                        format!("\n{text}")
                    };
                    let mut item = Map::new();
                    item.insert("type".to_owned(), json!("input_text"));
                    item.insert("text".to_owned(), json!(text));
                    insert_breakpoint(&mut item, breakpoint);
                    Value::Object(item)
                })
                .collect(),
        )
    } else {
        json!(texts.join("\n"))
    };
    Ok(json!({
        "type": "function_call_output",
        "call_id": call_id,
        "output": output,
    }))
}

fn user_message(message: &Value) -> Result<Value, FactoryError> {
    let parts = parts_of(message)?
        .iter()
        .map(|part| {
            if field(part, "type").as_str() != Some("text") {
                return Err(unsupported_part("user", part));
            }
            let mut item = Map::new();
            item.insert("type".to_owned(), json!("input_text"));
            item.insert("text".to_owned(), field(part, "text").clone());
            insert_breakpoint(&mut item, breakpoint(field(part, "providerOptions")));
            Ok(Value::Object(item))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "role": "user", "content": parts }))
}

fn parts_of(message: &Value) -> Result<&[Value], FactoryError> {
    field(message, "content")
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| FactoryError::new("prompt message has no content array"))
}

fn unsupported_part(role: &str, part: &Value) -> FactoryError {
    FactoryError::new(format!(
        "unsupported {role} part for responses continuation: {}",
        match field(part, "type").as_str() {
            Some(kind) => kind,
            None => "untyped",
        }
    ))
}

pub fn set_system_breakpoint(content: &mut Value, provider_options: &Value) {
    if let Some(mark) = breakpoint(provider_options) {
        *content = json!([{"type":"input_text","text":content,"prompt_cache_breakpoint":mark}]);
    }
}

fn breakpoint(provider_options: &Value) -> Option<&Value> {
    let breakpoint = field(field(provider_options, "openai"), "promptCacheBreakpoint");
    (!breakpoint.is_null()).then_some(breakpoint)
}

fn insert_breakpoint(item: &mut Map<String, Value>, breakpoint: Option<&Value>) {
    if let Some(breakpoint) = breakpoint {
        item.insert("prompt_cache_breakpoint".to_owned(), breakpoint.clone());
    }
}

fn scalar_breakpoint<'a>(output: &'a Value, result_options: &'a Value) -> Option<&'a Value> {
    if field(output, "type").as_str() == Some("content") {
        return None;
    }
    breakpoint(field(output, "providerOptions")).or_else(|| breakpoint(result_options))
}

fn function_output(output: &Value, breakpoint: Option<&Value>) -> Result<Value, FactoryError> {
    let text = match field(output, "type").as_str() {
        Some("text" | "error-text") => field(output, "value")
            .as_str()
            .ok_or_else(|| FactoryError::new("text tool output has no string value"))?
            .to_owned(),
        Some("execution-denied") => match field(output, "reason").as_str() {
            Some(reason) => reason.to_owned(),
            None => "Tool call execution denied.".to_owned(),
        },
        Some("json" | "error-json") => field(output, "value").to_string(),
        Some("content") => return content_parts(output),
        other => {
            return Err(FactoryError::new(format!(
                "unsupported tool output type for responses continuation: {}",
                match other {
                    Some(kind) => kind,
                    None => "untyped",
                }
            )));
        }
    };
    Ok(match breakpoint {
        None => Value::String(text),
        Some(breakpoint) => json!([{
            "type": "input_text",
            "text": text,
            "prompt_cache_breakpoint": breakpoint,
        }]),
    })
}

fn content_parts(output: &Value) -> Result<Value, FactoryError> {
    let items = field(output, "value")
        .as_array()
        .ok_or_else(|| FactoryError::new("content tool output has no array value"))?;
    let parts = items
        .iter()
        .map(|item| {
            if field(item, "type").as_str() != Some("text") {
                let kind = match field(item, "type").as_str() {
                    Some(kind) => kind,
                    None => "untyped",
                };
                return Err(FactoryError::new(format!(
                    "unsupported tool content part: {kind}"
                )));
            }
            let mut part = Map::new();
            part.insert("type".to_owned(), json!("input_text"));
            part.insert("text".to_owned(), field(item, "text").clone());
            insert_breakpoint(&mut part, breakpoint(field(item, "providerOptions")));
            Ok(Value::Object(part))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Array(parts))
}

pub fn set_tools(request: &mut WireRequest, tools: Vec<Value>) -> Result<(), FactoryError> {
    let body = request
        .body
        .as_object_mut()
        .ok_or_else(|| FactoryError::new("responses request body is not an object"))?;
    if tools.is_empty() {
        body.remove("tools");
        body.remove("tool_choice");
    } else {
        body.insert("tool_choice".to_owned(), json!("auto"));
        body.insert("tools".to_owned(), Value::Array(tools));
    }
    Ok(())
}

pub fn function_tool(name: &str, description: &str, parameters: &Value) -> Value {
    let mut tool = Map::new();
    tool.insert("type".to_owned(), json!("function"));
    tool.insert("name".to_owned(), json!(name));
    tool.insert("description".to_owned(), json!(description));
    tool.insert("parameters".to_owned(), parameters.clone());
    tool.insert("strict".to_owned(), json!(false));
    Value::Object(tool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_conversion_matches_shipped_vectors() -> Result<(), FactoryError> {
        for line in
            include_str!("../../tests/turn/data/responses_continuation_vectors.jsonl").lines()
        {
            let row: Value =
                serde_json::from_str(line).map_err(|error| FactoryError::new(error.to_string()))?;
            let name = row["name"].as_str().unwrap_or_default();
            let options = ConversionOptions {
                is_reasoning_model: row["options"]["isReasoningModel"].as_bool() == Some(true),
                has_previous_response_id: row["options"]["hasPreviousResponseId"].as_bool()
                    == Some(true),
            };
            let prompt = row["prompt"]
                .as_array()
                .ok_or_else(|| FactoryError::new(format!("{name}: no prompt")))?;
            let converted = convert_prompt(prompt, options)?;
            assert_eq!(
                converted.input,
                row["input"].as_array().cloned().unwrap_or_default(),
                "{name}: input"
            );
            let warnings: Vec<String> = row["warnings"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|w| w.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            assert_eq!(converted.warnings, warnings, "{name}: warnings");
        }
        Ok(())
    }

    fn request() -> WireRequest {
        WireRequest {
            path: "/v1/responses".to_owned(),
            headers: Default::default(),
            body: json!({
                "model": "gpt-4o-mini",
                "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }],
                "stream": true,
            }),
        }
    }

    #[test]
    fn tools_set_tool_choice_auto_and_empty_removes_both() -> Result<(), FactoryError> {
        let mut request = request();
        let tool = function_tool("task_check", "Check", &json!({ "type": "object" }));

        set_tools(&mut request, vec![tool.clone()])?;
        assert_eq!(request.body["tool_choice"], json!("auto"));
        assert_eq!(request.body["tools"], json!([tool]));

        set_tools(&mut request, Vec::new())?;
        assert!(request.body.get("tools").is_none());
        assert!(request.body.get("tool_choice").is_none());
        Ok(())
    }
}
