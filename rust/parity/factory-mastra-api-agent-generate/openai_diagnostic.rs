//! Public validation diagnostics for terminal Responses events, in AI SDK union order.
use mastra_contracts::js_json::write_js_value;
use serde_json::{Value, json};

type Field = (&'static str, Kind);
type Fields = &'static [Field];

#[derive(Clone, Copy)]
enum Kind {
    String,
    Number,
    Object(Fields),
    DiscriminatedObject,
    OptionalString,
    OptionalNumber,
    OptionalObject(Fields),
}
use Kind::{
    DiscriminatedObject, Number, Object, OptionalNumber, OptionalObject, OptionalString,
    String as Text,
};

const RESPONSE_IDENTITY: Fields = &[
    ("id", Text),
    ("created_at", Number),
    ("model", Text),
    ("service_tier", OptionalString),
];
const INCOMPLETE_DETAILS: Fields = &[("reason", Text)];
const REASONING: Fields = &[("context", OptionalString)];
const COMPLETION: Fields = &[
    ("incomplete_details", OptionalObject(INCOMPLETE_DETAILS)),
    ("reasoning", OptionalObject(REASONING)),
    ("service_tier", OptionalString),
];
const FAILED_RESPONSE: Fields = &[
    (
        "error",
        OptionalObject(&[("code", OptionalString), ("message", Text)]),
    ),
    ("incomplete_details", OptionalObject(INCOMPLETE_DETAILS)),
    ("reasoning", OptionalObject(REASONING)),
    ("service_tier", OptionalString),
];
const FAILED: Fields = &[
    ("sequence_number", Number),
    ("response", Object(FAILED_RESPONSE)),
];
const NESTED_ERROR: Fields = &[
    ("sequence_number", Number),
    (
        "error",
        Object(&[
            ("type", Text),
            ("code", OptionalString),
            ("message", Text),
            ("param", OptionalString),
        ]),
    ),
];
const FLAT_ERROR: Fields = &[
    ("sequence_number", Number),
    ("code", OptionalString),
    ("message", Text),
    ("param", OptionalString),
];
const ITEM: Fields = &[("output_index", Number), ("item", DiscriminatedObject)];
const ITEM_DELTA: Fields = &[("item_id", Text), ("output_index", Number), ("delta", Text)];
const SUMMARY: Fields = &[("item_id", Text), ("summary_index", Number)];

// The shipped app's union includes both error shapes and rejects recognized
// chunk types in its final extension/fallback branch.
const UNION: &[(&[&str], Fields)] = &[
    (
        &["response.output_text.delta"],
        &[
            ("item_id", Text),
            ("output_index", OptionalNumber),
            ("delta", Text),
        ],
    ),
    (
        &["response.completed", "response.incomplete"],
        &[("response", Object(COMPLETION))],
    ),
    (&["response.failed"], FAILED),
    (
        &["response.created"],
        &[("response", Object(RESPONSE_IDENTITY))],
    ),
    (
        &["response.in_progress"],
        &[("response", Object(RESPONSE_IDENTITY))],
    ),
    (&["response.output_item.added"], ITEM),
    (&["response.output_item.done"], ITEM),
    (&["response.function_call_arguments.delta"], ITEM_DELTA),
    (
        &["response.function_call_arguments.done"],
        &[
            ("item_id", Text),
            ("output_index", Number),
            ("arguments", Text),
        ],
    ),
    (&["response.custom_tool_call_input.delta"], ITEM_DELTA),
    (
        &["response.image_generation_call.partial_image"],
        &[
            ("item_id", Text),
            ("output_index", Number),
            ("partial_image_b64", Text),
        ],
    ),
    (&["response.code_interpreter_call_code.delta"], ITEM_DELTA),
    (
        &["response.code_interpreter_call_code.done"],
        &[("item_id", Text), ("output_index", Number), ("code", Text)],
    ),
    (
        &["response.output_text.annotation.added"],
        &[("annotation", DiscriminatedObject)],
    ),
    (&["response.reasoning_summary_part.added"], SUMMARY),
    (
        &["response.reasoning_summary_text.delta"],
        &[
            ("item_id", Text),
            ("summary_index", Number),
            ("delta", Text),
        ],
    ),
    (&["response.reasoning_summary_part.done"], SUMMARY),
    (
        &["response.apply_patch_call_operation_diff.delta"],
        ITEM_DELTA,
    ),
    (
        &["response.apply_patch_call_operation_diff.done"],
        &[("item_id", Text), ("output_index", Number), ("diff", Text)],
    ),
    (&["error"], NESTED_ERROR),
    (&["error"], FLAT_ERROR),
];

fn kind(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

impl Kind {
    fn expected(self) -> &'static str {
        match self {
            Text | OptionalString => "string",
            Number | OptionalNumber => "number",
            Object(_) | OptionalObject(_) | DiscriminatedObject => "object",
        }
    }

    fn accepts(self, value: Option<&Value>) -> bool {
        self.expected() == kind(value)
            || (matches!(self, OptionalString | OptionalNumber | OptionalObject(_))
                && value.is_none_or(Value::is_null))
    }
}

fn matches_fields(value: &Value, fields: Fields) -> bool {
    fields.iter().all(|&(key, field)| {
        let value = value.get(key);
        field.accepts(value)
            && match (field, value) {
                (Object(fields) | OptionalObject(fields), Some(value @ Value::Object(_))) => {
                    matches_fields(value, fields)
                }
                _ => true,
            }
    })
}

pub(super) fn failed(frame: &Value) -> bool {
    matches_fields(frame, FAILED)
}

pub(super) fn nested_error(frame: &Value) -> bool {
    matches_fields(frame, NESTED_ERROR)
}

pub(super) fn flat_error(frame: &Value) -> bool {
    matches_fields(frame, FLAT_ERROR)
}

fn field_issues(
    value: &Value,
    fields: Fields,
    path: &mut Vec<&'static str>,
    issues: &mut Vec<Value>,
) {
    for &(key, field) in fields {
        path.push(key);
        let value = value.get(key);
        if !field.accepts(value) {
            let expected = field.expected();
            let message = format!(
                "Invalid input: expected {expected}, received {}",
                kind(value)
            );
            // Zod emits the same issue with a different key order for a discriminated union.
            let issue = if matches!(field, DiscriminatedObject) {
                json!({"code":"invalid_type","expected":expected,"path":path,"message":message})
            } else {
                json!({"expected":expected,"code":"invalid_type","path":path,"message":message})
            };
            issues.push(issue);
        } else if let (Object(fields) | OptionalObject(fields), Some(value @ Value::Object(_))) =
            (field, value)
        {
            field_issues(value, fields, path, issues);
        }
        path.pop();
    }
}

fn branch_issues(frame: &Value, types: &[&str], fields: Fields) -> Vec<Value> {
    let mut issues = Vec::new();
    if !frame["type"]
        .as_str()
        .is_some_and(|tag| types.contains(&tag))
    {
        let message = match types {
            [tag] => format!("Invalid input: expected \"{tag}\""),
            [first, second] => format!("Invalid option: expected one of \"{first}\"|\"{second}\""),
            _ => "Invalid input".to_owned(),
        };
        issues
            .push(json!({"code":"invalid_value","values":types,"path":["type"],"message":message}));
    }
    field_issues(frame, fields, &mut Vec::new(), &mut issues);
    issues
}

pub(super) fn invalid_terminal(frame: Value) -> Value {
    let mut branches: Vec<_> = UNION
        .iter()
        .map(|(types, fields)| branch_issues(&frame, types, fields))
        .collect();
    branches.push(vec![json!({"code":"custom","path":[],"message":"Known response chunk failed schema validation"})]);
    let issues =
        json!([{"code":"invalid_union","errors":branches,"path":[],"message":"Invalid input"}]);
    let cause = format!("{issues:#}");
    let mut message = String::from("Type validation failed: Value: ");
    write_js_value(&frame, &mut message);
    message.push_str(".\nError message: ");
    message.push_str(&cause);
    json!({"type":"error","error":{
        "message":message,"name":"AI_TypeValidationError",
        "cause":{"message":cause,"name":"ZodError","stack":format!("ZodError: {cause}")},
        "value":frame
    }})
}
