//! Native structured-output generation for dataset generate-items and cluster-failures.
//! Mirrors @mastra/server's datasets handlers: one `/responses` call carrying a json_schema
//! text format, then zod-style validation of the parsed object. Generated items are returned
//! for review and never persisted.

use super::super::factory_mastra_api_agent_generate::{output_text, post_responses};
use super::super::factory_mastra_api_agents::models_dev_provider;
use super::*;

const GENERATE_ITEMS_SYSTEM_PROMPT: &str = r#"You are a test data generation expert. Your job is to generate realistic, diverse test data items for an AI agent evaluation dataset.

You will be given context about the agent being tested — its purpose, system prompt, and available tools. Use this to generate inputs that thoroughly exercise the agent's capabilities.

Generate test items that:
1. Are realistic and diverse — cover edge cases, different complexities, and various scenarios
2. Match the provided schemas exactly
3. Include ground truth values when a ground truth schema is provided
4. Vary in difficulty (easy, medium, hard cases)
5. Include potential edge cases and tricky inputs
6. Test different aspects of the agent's capabilities based on its tools and instructions

Return the items as a JSON array."#;

const CLUSTER_FAILURES_SYSTEM_PROMPT: &str = r#"You are an AI evaluation expert specializing in failure analysis. Given a set of failure items from an AI agent experiment, identify common failure patterns and assign descriptive tags to each item.

For each cluster you identify, provide:
- A short, descriptive tag label (2-5 words, lowercase, hyphenated, e.g., "no-tool-usage", "hallucination")
- A description explaining the common failure pattern
- The IDs of items that belong to this cluster

Also return a "proposedTags" array mapping each item ID to the tags you recommend, along with a brief "reason" explaining WHY those tags apply to that specific item. The reason should reference concrete evidence from the item's input/output/error.

Guidelines:
- Create between 1 and 8 clusters depending on the diversity of failures
- Every item must be assigned to at least one cluster unless there is no clear pattern of failure
- Focus on the root cause of failures, not surface-level symptoms
- If items have scores, use low scores as signals for the failure type
- Be specific about what went wrong
- IMPORTANT: If existing tags are provided, PREFER reusing them over creating new ones. Only create new tags when no existing tag fits.
- Items may already have tags — consider those when assigning new ones and avoid duplicating existing tags on an item.
- The "reason" field should be 1-2 sentences explaining the specific evidence for each tag assignment."#;

/// A zod-equivalent shape for a structured-output value.
enum Shape {
    String,
    Array {
        min: usize,
        max: Option<usize>,
        item: Box<Shape>,
    },
    Object(Vec<Field>),
}

struct Field {
    name: &'static str,
    shape: Shape,
    optional: bool,
}

fn required(name: &'static str, shape: Shape) -> Field {
    Field {
        name,
        shape,
        optional: false,
    }
}

fn array(item: Shape) -> Shape {
    Shape::Array {
        min: 0,
        max: None,
        item: Box::new(item),
    }
}

impl Shape {
    fn json_schema(&self) -> Value {
        match self {
            Shape::String => json!({"type":"string"}),
            Shape::Array { min, max, item } => {
                let mut schema = json!({"type":"array","items":item.json_schema(),"minItems":min});
                if let Some(max) = max {
                    schema["maxItems"] = json!(max);
                }
                schema
            }
            Shape::Object(fields) => {
                let required_names: Vec<&str> = fields
                    .iter()
                    .filter(|field| !field.optional)
                    .map(|field| field.name)
                    .collect();
                let properties = fields
                    .iter()
                    .map(|field| (field.name.to_owned(), field.shape.json_schema()))
                    .collect();
                json!({
                    "type":"object",
                    "properties":Value::Object(properties),
                    "required":required_names,
                    "additionalProperties":false
                })
            }
        }
    }
}

/// Zod issues as `(dotted path, zod message)`; an empty path is the root.
type Issues = Vec<(String, String)>;

fn join_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn wrong_type(path: &str, expected: &str, value: Option<&Value>, issues: &mut Issues) {
    issues.push((
        path.to_owned(),
        format!(
            "Invalid input: expected {expected}, received {}",
            json_type_name(value)
        ),
    ));
}

/// Zod's length checks; they also run on string values because zod reads JavaScript `.length`.
fn push_length_issues(
    len: usize,
    min: usize,
    max: Option<usize>,
    origin: &str,
    noun: &str,
    path: &str,
    issues: &mut Issues,
) {
    if len < min {
        issues.push((
            path.to_owned(),
            format!("Too small: expected {origin} to have >={min} {noun}"),
        ));
    }
    if let Some(max) = max
        && len > max
    {
        issues.push((
            path.to_owned(),
            format!("Too big: expected {origin} to have <={max} {noun}"),
        ));
    }
}

fn validate(shape: &Shape, value: Option<&Value>, path: &str, issues: &mut Issues) {
    match shape {
        Shape::String => {
            if !value.is_some_and(Value::is_string) {
                wrong_type(path, "string", value, issues);
            }
        }
        Shape::Array { min, max, item } => match value.and_then(Value::as_array) {
            Some(elements) => {
                push_length_issues(elements.len(), *min, *max, "array", "items", path, issues);
                for (index, element) in elements.iter().enumerate() {
                    validate(
                        item,
                        Some(element),
                        &join_path(path, &index.to_string()),
                        issues,
                    );
                }
            }
            None => {
                wrong_type(path, "array", value, issues);
                if let Some(text) = value.and_then(Value::as_str) {
                    push_length_issues(
                        text.encode_utf16().count(),
                        *min,
                        *max,
                        "string",
                        "characters",
                        path,
                        issues,
                    );
                }
            }
        },
        Shape::Object(fields) => match value.and_then(Value::as_object) {
            Some(object) => {
                for field in fields {
                    let child = object.get(field.name);
                    if child.is_none() && field.optional {
                        continue;
                    }
                    validate(&field.shape, child, &join_path(path, field.name), issues);
                }
            }
            None => wrong_type(path, "object", value, issues),
        },
    }
}

fn structured_error(issues: &Issues) -> String {
    let lines: Vec<String> = issues
        .iter()
        .map(|(path, message)| {
            let path = if path.is_empty() { "root" } else { path };
            format!("- {path}: {message}")
        })
        .collect();
    format!("Structured output validation failed: {}", lines.join("\n"))
}

fn generated_items_shape(count: usize) -> Shape {
    Shape::Object(vec![required(
        "items",
        Shape::Array {
            min: 1,
            max: Some(count),
            item: Box::new(Shape::Object(vec![
                required("input", Shape::String),
                Field {
                    name: "groundTruth",
                    shape: Shape::String,
                    optional: true,
                },
            ])),
        },
    )])
}

fn clusters_shape() -> Shape {
    Shape::Object(vec![
        required(
            "clusters",
            array(Shape::Object(vec![
                required("id", Shape::String),
                required("label", Shape::String),
                required("description", Shape::String),
                required("itemIds", array(Shape::String)),
            ])),
        ),
        required(
            "proposedTags",
            array(Shape::Object(vec![
                required("itemId", Shape::String),
                required("tags", array(Shape::String)),
                required("reason", Shape::String),
            ])),
        ),
    ])
}

/// Splits `provider/model` like mastra's model router; only `openai` is served natively.
fn split_model_id(model: &str) -> Result<(&str, &str), (StatusCode, String)> {
    model
        .split_once('/')
        .filter(|(provider, id)| !provider.is_empty() && !id.is_empty())
        .ok_or_else(|| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "Attempted to parse provider/model from {model} but this ID doesn't appear to contain a provider"
                ),
            )
        })
}

/// Mirrors @mastra/core's object handler: crop to the `<|message|>` channel, unwrap a
/// ```json fence, keep the last top-level object, escape raw control characters inside
/// strings, then parse with partial-JSON repair as the fallback. `None` is JavaScript `undefined`.
fn parse_structured_text(raw: &str) -> Option<Value> {
    let unfenced = strip_json_fence(crop_message(raw));
    let extracted = last_balanced_object(unfenced).unwrap_or(unfenced);
    let text = escape_control_chars_in_strings(extracted);
    serde_json::from_str(&text)
        .ok()
        .or_else(|| serde_json::from_str(&repair_partial_json(&text)).ok())
}

/// Keeps the text after the first `<|message|>` marker when anything follows it.
fn crop_message(text: &str) -> &str {
    const MARKER: &str = "<|message|>";
    text.find(MARKER)
        .map(|at| &text[at + MARKER.len()..])
        .filter(|rest| !rest.is_empty())
        .unwrap_or(text)
}

/// Unwraps a leading ```json fence; without a closing fence only the opener is dropped.
fn strip_json_fence(text: &str) -> &str {
    let trimmed = text.trim_start();
    let Some(after) = trimmed.strip_prefix("```json") else {
        return text;
    };
    if after.starts_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_') {
        return text;
    }
    let body = after.trim();
    body.strip_suffix("```")
        .map(str::trim)
        .filter(|inner| !inner.is_empty())
        .unwrap_or_else(|| after.trim_start())
}

/// The last top-level `{...}` block, unless the text already starts as JSON.
fn last_balanced_object(text: &str) -> Option<&str> {
    if text.trim().starts_with(['{', '[']) {
        return None;
    }
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut last = None;
    let mut in_string = false;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            in_string = !in_string;
        } else if in_string {
            continue;
        } else if ch == '{' {
            if depth == 0 {
                start = index;
            }
            depth += 1;
        } else if ch == '}' && depth > 0 {
            depth -= 1;
            if depth == 0 {
                last = Some(&text[start..=index]);
            }
        }
    }
    last
}

/// Escapes raw newlines, carriage returns and tabs that appear inside JSON string literals.
fn escape_control_chars_in_strings(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                out.push(ch);
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '"' => {
                in_string = !in_string;
                out.push(ch);
            }
            '\n' if in_string => out.push_str("\\n"),
            '\r' if in_string => out.push_str("\\r"),
            '\t' if in_string => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

/// Parser states of mastra's `fixJson` repair scanner.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Partial {
    Root,
    Finish,
    ObjectStart,
    ObjectAfterComma,
    ObjectKey,
    ObjectAfterKey,
    ObjectBeforeValue,
    ObjectAfterValue,
    InString,
    ArrayStart,
    ArrayAfterValue,
    ArrayAfterComma,
    StringEscape,
    Number,
    Literal,
}

/// Port of mastra's `fixJson`: closes whatever a truncated JSON prefix left open.
struct PartialScanner {
    stack: Vec<Partial>,
    last_valid: Option<usize>,
    literal_start: usize,
}

impl PartialScanner {
    fn top(&self) -> Option<Partial> {
        self.stack.last().copied()
    }

    fn replace_top(&mut self, next: Partial) {
        self.stack.pop();
        self.stack.push(next);
    }

    fn value_start(&mut self, ch: char, index: usize, swap: Partial) {
        let entered = match ch {
            '"' => Partial::InString,
            '{' => Partial::ObjectStart,
            '[' => Partial::ArrayStart,
            '0'..='9' | '-' => Partial::Number,
            'f' | 't' | 'n' => Partial::Literal,
            _ => return,
        };
        if ch != '-' {
            self.last_valid = Some(index);
        }
        if matches!(ch, 'f' | 't' | 'n') {
            self.literal_start = index;
        }
        self.replace_top(swap);
        self.stack.push(entered);
    }

    fn after_object_value(&mut self, ch: char, index: usize) {
        match ch {
            ',' => self.replace_top(Partial::ObjectAfterComma),
            '}' => {
                self.last_valid = Some(index);
                self.stack.pop();
            }
            _ => {}
        }
    }

    fn after_array_value(&mut self, ch: char, index: usize) {
        match ch {
            ',' => self.replace_top(Partial::ArrayAfterComma),
            ']' => {
                self.last_valid = Some(index);
                self.stack.pop();
            }
            _ => {}
        }
    }

    fn after_value(&mut self, ch: char, index: usize) {
        match self.top() {
            Some(Partial::ObjectAfterValue) => self.after_object_value(ch, index),
            Some(Partial::ArrayAfterValue) => self.after_array_value(ch, index),
            _ => {}
        }
    }

    fn number(&mut self, ch: char, index: usize) {
        match ch {
            '0'..='9' => self.last_valid = Some(index),
            'e' | 'E' | '-' | '.' => {}
            ',' => {
                self.stack.pop();
                self.after_value(ch, index);
            }
            '}' => {
                self.stack.pop();
                if self.top() == Some(Partial::ObjectAfterValue) {
                    self.after_object_value(ch, index);
                }
            }
            ']' => {
                self.stack.pop();
                if self.top() == Some(Partial::ArrayAfterValue) {
                    self.after_array_value(ch, index);
                }
            }
            _ => {
                self.stack.pop();
            }
        }
    }

    fn literal(&mut self, ch: char, index: usize, input: &[char]) {
        let partial: String = input[self.literal_start..=index].iter().collect();
        if ["false", "true", "null"]
            .iter()
            .any(|word| word.starts_with(partial.as_str()))
        {
            self.last_valid = Some(index);
        } else {
            self.stack.pop();
            self.after_value(ch, index);
        }
    }

    fn step(&mut self, ch: char, index: usize, input: &[char]) {
        match self.top() {
            Some(Partial::Root) => self.value_start(ch, index, Partial::Finish),
            Some(Partial::ObjectStart) => match ch {
                '"' => self.replace_top(Partial::ObjectKey),
                '}' => {
                    self.last_valid = Some(index);
                    self.stack.pop();
                }
                _ => {}
            },
            Some(Partial::ObjectAfterComma) if ch == '"' => {
                self.replace_top(Partial::ObjectKey);
            }
            Some(Partial::ObjectKey) if ch == '"' => self.replace_top(Partial::ObjectAfterKey),
            Some(Partial::ObjectAfterKey) if ch == ':' => {
                self.replace_top(Partial::ObjectBeforeValue);
            }
            Some(Partial::ObjectBeforeValue) => {
                self.value_start(ch, index, Partial::ObjectAfterValue);
            }
            Some(Partial::ObjectAfterValue) => self.after_object_value(ch, index),
            Some(Partial::InString) => match ch {
                '"' => {
                    self.stack.pop();
                    self.last_valid = Some(index);
                }
                '\\' => self.stack.push(Partial::StringEscape),
                _ => self.last_valid = Some(index),
            },
            Some(Partial::ArrayStart) => match ch {
                ']' => {
                    self.last_valid = Some(index);
                    self.stack.pop();
                }
                _ => {
                    self.last_valid = Some(index);
                    self.value_start(ch, index, Partial::ArrayAfterValue);
                }
            },
            Some(Partial::ArrayAfterValue) => match ch {
                ',' => self.replace_top(Partial::ArrayAfterComma),
                ']' => {
                    self.last_valid = Some(index);
                    self.stack.pop();
                }
                _ => self.last_valid = Some(index),
            },
            Some(Partial::ArrayAfterComma) => {
                self.value_start(ch, index, Partial::ArrayAfterValue);
            }
            Some(Partial::StringEscape) => {
                self.stack.pop();
                self.last_valid = Some(index);
            }
            Some(Partial::Number) => self.number(ch, index),
            Some(Partial::Literal) => self.literal(ch, index, input),
            _ => {}
        }
    }

    fn finish(&self, input: &[char]) -> String {
        let mut result: String = input[..self.last_valid.map_or(0, |last| last + 1)]
            .iter()
            .collect();
        for state in self.stack.iter().rev() {
            match state {
                Partial::InString => result.push('"'),
                Partial::ObjectStart
                | Partial::ObjectKey
                | Partial::ObjectAfterKey
                | Partial::ObjectAfterComma
                | Partial::ObjectBeforeValue
                | Partial::ObjectAfterValue => result.push('}'),
                Partial::ArrayStart | Partial::ArrayAfterComma | Partial::ArrayAfterValue => {
                    result.push(']');
                }
                Partial::Literal => {
                    let partial: String = input[self.literal_start..].iter().collect();
                    if let Some(word) = ["true", "false", "null"]
                        .into_iter()
                        .find(|word| word.starts_with(partial.as_str()))
                    {
                        result.push_str(&word[partial.len()..]);
                    }
                }
                _ => {}
            }
        }
        result
    }
}

/// Repairs a truncated JSON prefix the way mastra's `fixJson` does.
fn repair_partial_json(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut scanner = PartialScanner {
        stack: vec![Partial::Root],
        last_valid: None,
        literal_start: 0,
    };
    for (index, &ch) in chars.iter().enumerate() {
        scanner.step(ch, index, &chars);
    }
    scanner.finish(&chars)
}

/// Mastra's `ModelsDevGateway.getApiKey` checks, in its order, before any request is sent.
fn models_dev_credentials(provider: &str, model: &str) -> Result<(), (StatusCode, String)> {
    let config = models_dev_provider(provider).ok_or_else(|| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not find config for provider {provider} with model id {model}"),
        )
    })?;
    let names: Vec<&str> = match config.get("apiKeyEnvVar") {
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(name)) => vec![name.as_str()],
        _ => Vec::new(),
    };
    if names
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|key| !key.is_empty()))
    {
        return Ok(());
    }
    Err((
        StatusCode::INTERNAL_SERVER_ERROR,
        format!(
            "Could not find API key process.env.{} for model id {model}",
            names.join(" or ")
        ),
    ))
}

/// Runs one structured-output generation and returns the validated object.
async fn generate_structured(
    model: &str,
    system: &str,
    user: &str,
    shape: &Shape,
) -> Result<Value, (StatusCode, String)> {
    let (provider, model_id) = split_model_id(model)?;
    if provider != "openai" {
        models_dev_credentials(provider, model)?;
        return Err((
            StatusCode::BAD_GATEWAY,
            "Model provider request failed".to_owned(),
        ));
    }
    let body = json!({
        "model": model_id,
        "input": [
            {"role":"system","content":system},
            {"role":"user","content":[{"type":"input_text","text":user}]}
        ],
        "text": {"format": {
            "type":"json_schema",
            "name":"structured_output",
            "schema":shape.json_schema()
        }}
    });
    let response = match post_responses(&body).await {
        Some(Ok(response)) if response.status().is_success() => response,
        Some(Ok(response)) => {
            return Err((
                StatusCode::BAD_GATEWAY,
                format!(
                    "Model provider returned HTTP {}",
                    response.status().as_u16()
                ),
            ));
        }
        None | Some(Err(_)) => {
            return Err((
                StatusCode::BAD_GATEWAY,
                "Model provider request failed".to_owned(),
            ));
        }
    };
    let raw = response.bytes().await.map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Model provider request failed".to_owned(),
        )
    })?;
    let provider_response: Value = serde_json::from_slice(&raw).map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Invalid response from model provider".to_owned(),
        )
    })?;
    let parsed = output_text(&provider_response).and_then(parse_structured_text);
    let mut issues = Vec::new();
    validate(shape, parsed.as_ref(), "", &mut issues);
    match parsed {
        Some(value) if issues.is_empty() => Ok(value),
        _ => Err((StatusCode::INTERNAL_SERVER_ERROR, structured_error(&issues))),
    }
}

/// Dataset fields the generator prompt is built from.
pub(super) struct DatasetDetails {
    name: String,
    description: Option<String>,
    input_schema: Option<Value>,
    ground_truth_schema: Option<Value>,
}

pub(super) async fn load_dataset_details(
    pool: &PgPool,
    dataset_id: &str,
) -> Result<Option<DatasetDetails>, sqlx::Error> {
    let row = sqlx::query_as::<_, (String, Option<String>, Option<Value>, Option<Value>)>(
        "SELECT name, description, \"inputSchema\", \"groundTruthSchema\" FROM mastra_datasets WHERE id=$1",
    )
    .bind(dataset_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(
        |(name, description, input_schema, ground_truth_schema)| DatasetDetails {
            name,
            description,
            input_schema: input_schema.filter(|schema| !schema.is_null()),
            ground_truth_schema: ground_truth_schema.filter(|schema| !schema.is_null()),
        },
    ))
}

fn non_empty_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn agent_context_section(context: &Value) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(description) = non_empty_str(context, "description") {
        parts.push(format!("Agent description: {description}"));
    }
    if let Some(instructions) = non_empty_str(context, "instructions") {
        parts.push(format!("Agent system prompt:\n{instructions}"));
    }
    let tools: Vec<&str> = context["tools"]
        .as_array()
        .map(|tools| tools.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !tools.is_empty() {
        parts.push(format!("Agent tools: {}", tools.join(", ")));
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

fn schema_context(dataset: &DatasetDetails) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(schema) = &dataset.input_schema {
        parts.push(format!("Input schema:\n{}", schema_pretty(schema)));
    }
    if let Some(schema) = &dataset.ground_truth_schema {
        parts.push(format!("Ground truth schema:\n{}", schema_pretty(schema)));
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

fn schema_pretty(schema: &Value) -> String {
    serde_json::to_string_pretty(schema).unwrap_or_default()
}

/// Parses a JSON string when possible; otherwise keeps the raw text.
fn parse_json_or_text(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

pub(super) async fn generate_items(
    dataset: &DatasetDetails,
    model: &str,
    count: usize,
    prompt: &str,
    agent_context: Option<&Value>,
) -> Result<Value, (StatusCode, String)> {
    let agent_section = agent_context.and_then(agent_context_section);
    let user = [
        Some(format!(
            "Generate exactly {count} test items for a dataset named \"{}\".",
            dataset.name
        )),
        dataset
            .description
            .as_deref()
            .filter(|description| !description.is_empty())
            .map(|description| format!("Dataset description: {description}")),
        agent_section.map(|section| format!("--- AGENT CONTEXT ---\n{section}")),
        schema_context(dataset),
        Some(format!("User's request: {prompt}")),
        Some(format!("Return exactly {count} items.")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n\n");
    let generated = generate_structured(
        model,
        GENERATE_ITEMS_SYSTEM_PROMPT,
        &user,
        &generated_items_shape(count),
    )
    .await?;
    let items: Vec<Value> = generated["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            let mut out = json!({
                "input": parse_json_or_text(item["input"].as_str().unwrap_or_default())
            });
            if let Some(ground_truth) = item["groundTruth"].as_str() {
                out["groundTruth"] = parse_json_or_text(ground_truth);
            }
            out
        })
        .collect();
    Ok(json!({ "items": items }))
}

fn push_json(parts: &mut Vec<String>, label: &str, value: Option<&Value>) {
    if let Some(value) = value.filter(|value| !value.is_null()) {
        parts.push(format!("  {label}: {value}"));
    }
}

fn item_summary(index: usize, item: &Value) -> String {
    let mut parts = vec![format!(
        "Item {} (id: {}):",
        index + 1,
        item["id"].as_str().unwrap_or_default()
    )];
    push_json(&mut parts, "Input", item.get("input"));
    push_json(&mut parts, "Output", item.get("output"));
    if let Some(error) = item.get("error").filter(|error| !error.is_null()) {
        let text = error
            .as_str()
            .map_or_else(|| error.to_string(), str::to_owned);
        parts.push(format!("  Error: {text}"));
    }
    push_json(&mut parts, "Scores", item.get("scores"));
    let existing_tags: Vec<&str> = item["existingTags"]
        .as_array()
        .map(|tags| tags.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !existing_tags.is_empty() {
        parts.push(format!("  Existing tags: {}", existing_tags.join(", ")));
    }
    parts.join("\n")
}

pub(super) async fn generate_clusters(
    model: &str,
    items: &[Value],
    available_tags: &[String],
    prompt: Option<&str>,
) -> Result<Value, (StatusCode, String)> {
    let summaries: Vec<String> = items
        .iter()
        .enumerate()
        .map(|(index, item)| item_summary(index, item))
        .collect();
    let mut user = format!(
        "Analyze these {} failure items and group them into clusters of common failure patterns:\n\n{}",
        items.len(),
        summaries.join("\n\n")
    );
    if !available_tags.is_empty() {
        user.push_str(&format!(
            "\n\nExisting tag vocabulary (prefer reusing these): {}",
            available_tags.join(", ")
        ));
    }
    if let Some(prompt) = prompt {
        user.push_str(&format!(
            "\n\nAdditional instructions from the reviewer: {prompt}"
        ));
    }
    user.push_str(
        "\n\nReturn both \"clusters\" (grouping items by pattern) and \"proposedTags\" (a list mapping each item ID to the tag labels you recommend, with a \"reason\" explaining why). For proposedTags, only include NEW tags to add — do not repeat tags the item already has.",
    );
    let generated = generate_structured(
        model,
        CLUSTER_FAILURES_SYSTEM_PROMPT,
        &user,
        &clusters_shape(),
    )
    .await?;
    let clusters: Vec<Value> = generated["clusters"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|cluster| {
            json!({
                "id": cluster["id"],
                "label": cluster["label"],
                "description": cluster["description"],
                "itemIds": cluster["itemIds"]
            })
        })
        .collect();
    let proposed_tags: Vec<Value> = generated["proposedTags"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tag| json!({"itemId": tag["itemId"], "tags": tag["tags"], "reason": tag["reason"]}))
        .collect();
    Ok(json!({"clusters": clusters, "proposedTags": proposed_tags}))
}
