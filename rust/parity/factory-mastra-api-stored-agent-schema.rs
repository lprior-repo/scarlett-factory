//! Native port of the shipped stored-agent snapshot config zod schema
//! (`snapshotConfigSchema` in stored-agents-DcyDMKP2.js) as used by export and
//! change-request bodies. zod 4 reports every failing union as one `Invalid input`
//! issue at the union's own path, so union fields only need a validity check; the
//! non-union fields carry zod's typed messages and nested paths.

use serde_json::{Map, Value};

use super::factory_mastra_api_stored_agents::{received, received_or_undefined};

/// `ruleSchema.operator`.
const RULE_OPERATORS: [&str; 12] = [
    "equals",
    "not_equals",
    "contains",
    "not_contains",
    "greater_than",
    "less_than",
    "greater_than_or_equal",
    "less_than_or_equal",
    "in",
    "not_in",
    "exists",
    "not_exists",
];

fn string_field(map: &Map<String, Value>, key: &str) -> bool {
    map.get(key).is_some_and(Value::is_string)
}

/// `ruleSchema`.
fn rule_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    string_field(map, "field")
        && map
            .get("operator")
            .and_then(Value::as_str)
            .is_some_and(|operator| RULE_OPERATORS.contains(&operator))
}

/// `ruleGroupSchema` (`level` 0) and its depth-limited variants: rule groups nest at most
/// two levels below the top, and the deepest level holds rules only.
fn rule_group_valid(value: &Value, level: u8) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    matches!(
        map.get("operator").and_then(Value::as_str),
        Some("AND" | "OR")
    ) && map
        .get("conditions")
        .and_then(Value::as_array)
        .is_some_and(|conditions| {
            conditions.iter().all(|condition| {
                rule_valid(condition) || (level < 2 && rule_group_valid(condition, level + 1))
            })
        })
}

/// An optional `rules` key: absent is valid, and `null` is not (zod `optional` takes only `undefined`).
fn rules_valid(map: &Map<String, Value>) -> bool {
    map.get("rules")
        .is_none_or(|rules| rule_group_valid(rules, 0))
}

/// `agentInstructionBlockSchema`, discriminated on `type`.
fn instruction_block_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    match map.get("type").and_then(Value::as_str) {
        Some("text") => string_field(map, "content"),
        Some("prompt_block_ref") => string_field(map, "id") && rules_valid(map),
        Some("prompt_block") => string_field(map, "content") && rules_valid(map),
        _ => false,
    }
}

/// `instructionsSchema`: a string or an array of instruction blocks.
fn instructions_valid(value: &Value) -> bool {
    value.is_string()
        || value
            .as_array()
            .is_some_and(|blocks| blocks.iter().all(instruction_block_valid))
}

/// `modelConfigSchema` (passthrough, so extra keys are kept).
fn model_config_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| string_field(map, "provider") && string_field(map, "name"))
}

/// `toolConfigSchema`, shared by tools, workflows and agents.
fn tool_config_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    map.get("description").is_none_or(Value::is_string) && rules_valid(map)
}

/// `toolsConfigSchema` and the record-of-tool-config fields.
fn tool_record_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(tool_config_valid))
}

/// `conditionalFieldSchema`: a static value or an array of `{ value, rules? }` variants.
fn conditional_valid(value: &Value, valid: fn(&Value) -> bool) -> bool {
    valid(value)
        || value.as_array().is_some_and(|variants| {
            variants.iter().all(|variant| {
                variant
                    .as_object()
                    .is_some_and(|map| map.get("value").is_some_and(valid) && rules_valid(map))
            })
        })
}

/// One zod `Invalid input` issue when an optional union-typed field is present and invalid.
fn union_issue(
    issues: &mut Vec<Value>,
    body: &Map<String, Value>,
    field: &str,
    valid: fn(&Value) -> bool,
) {
    if body.get(field).is_some_and(|value| !valid(value)) {
        issues.push(serde_json::json!({"field": field, "message": "Invalid input"}));
    }
}

/// A present optional field whose zod type is not a union: `Invalid input: expected {kind}, received {type}`.
fn typed_issue(
    issues: &mut Vec<Value>,
    body: &Map<String, Value>,
    field: &str,
    kind: &str,
    valid: fn(&Value) -> bool,
) {
    if let Some(value) = body.get(field).filter(|value| !valid(value)) {
        issues.push(serde_json::json!({
            "field": field,
            "message": format!("Invalid input: expected {kind}, received {}", received(value)),
        }));
    }
}

/// `modelListEntrySchema` elements of `modelList`, with nested paths in zod's shape order.
fn model_list_issues(body: &Map<String, Value>, issues: &mut Vec<Value>) {
    let Some(value) = body.get("modelList") else {
        return;
    };
    let Some(entries) = value.as_array() else {
        issues.push(serde_json::json!({
            "field": "modelList",
            "message": format!("Invalid input: expected array, received {}", received(value)),
        }));
        return;
    };
    const ENTRY_FIELDS: [(&str, &str); 5] = [
        ("id", "string"),
        ("provider", "string"),
        ("modelId", "string"),
        ("enabled", "boolean"),
        ("maxRetries", "number"),
    ];
    for (index, entry) in entries.iter().enumerate() {
        let path = format!("modelList.{index}");
        let Some(map) = entry.as_object() else {
            issues.push(serde_json::json!({
                "field": path,
                "message": format!("Invalid input: expected object, received {}", received(entry)),
            }));
            continue;
        };
        for (key, kind) in ENTRY_FIELDS {
            let field_value = map.get(key);
            let valid = field_value.is_some_and(|value| match kind {
                "string" => value.is_string(),
                "boolean" => value.is_boolean(),
                _ => value.is_number(),
            });
            if !valid {
                issues.push(serde_json::json!({
                    "field": format!("{path}.{key}"),
                    "message": format!("Invalid input: expected {kind}, received {}", received_or_undefined(field_value)),
                }));
            }
        }
    }
}

/// `mcpClientToolsConfigSchema`: `{ tools?: record of tool config }`.
fn mcp_tools_config_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.get("tools").is_none_or(tool_record_valid))
}

/// Record of `mcpClientToolsConfigSchema`, used by `integrationTools` and `mcpClients`.
fn mcp_tools_record_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(mcp_tools_config_valid))
}

/// `skillConfigSchema`.
fn skill_config_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    ["description", "instructions", "pin"]
        .iter()
        .all(|key| map.get(*key).is_none_or(Value::is_string))
        && map
            .get("strategy")
            .is_none_or(|strategy| matches!(strategy.as_str(), Some("latest" | "live")))
}

/// Record of `skillConfigSchema`.
fn skill_record_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(skill_config_valid))
}

/// `screencastOptionsSchema`.
fn screencast_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    map.get("format")
        .is_none_or(|format| matches!(format.as_str(), Some("jpeg" | "png")))
        && map.get("quality").is_none_or(|quality| {
            quality
                .as_f64()
                .is_some_and(|quality| (0.0..=100.0).contains(&quality))
        })
        && ["maxWidth", "maxHeight", "everyNthFrame"]
            .iter()
            .all(|key| map.get(*key).is_none_or(Value::is_number))
}

/// `browserConfigSchema`.
fn browser_config_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    string_field(map, "provider")
        && map.get("headless").is_none_or(Value::is_boolean)
        && map.get("viewport").is_none_or(|viewport| {
            viewport.as_object().is_some_and(|viewport| {
                ["width", "height"]
                    .iter()
                    .all(|key| viewport.get(*key).is_some_and(Value::is_number))
            })
        })
        && map.get("timeout").is_none_or(Value::is_number)
        && map.get("screencast").is_none_or(screencast_valid)
}

/// `browserRefSchema`: only the inline form is accepted.
fn browser_ref_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.get("type").and_then(Value::as_str) == Some("inline")
            && map.get("config").is_some_and(browser_config_valid)
    })
}

/// A zod issue from a field validator. `aborted` mirrors zod's `continue: false`: an aborted
/// issue fails its union option outright, while a non-aborted one (range checks, unknown keys)
/// lets a sole surviving option report its own messages.
struct Issue {
    field: String,
    message: String,
    aborted: bool,
}

fn aborted_issue(field: &str, message: &str) -> Issue {
    Issue {
        field: field.to_owned(),
        message: message.to_owned(),
        aborted: true,
    }
}

/// `Invalid input: expected {expected}, received {type}` for a value of the wrong type.
fn expected_issue(field: &str, expected: &str, value: Option<&Value>) -> Issue {
    aborted_issue(
        field,
        &format!(
            "Invalid input: expected {expected}, received {}",
            received_or_undefined(value)
        ),
    )
}

/// zod 4 `union`: an option with no issues passes. Otherwise, when exactly one option has no
/// aborting issue, its issues are reported as-is; any other failure is `Invalid input` at the
/// union path.
fn union_outcome(field: &str, options: Vec<Vec<Issue>>) -> Vec<Issue> {
    if options.iter().any(Vec::is_empty) {
        return Vec::new();
    }
    let mut lenient = options
        .into_iter()
        .filter(|issues| issues.iter().all(|issue| !issue.aborted));
    match (lenient.next(), lenient.next()) {
        (Some(only), None) => only,
        _ => vec![aborted_issue(field, "Invalid input")],
    }
}

/// `ratioSampling`: `rate` is `z.number().min(0).max(1)`, so range violations do not abort.
fn ratio_issues(field: &str, map: &Map<String, Value>) -> Vec<Issue> {
    if map.get("type").and_then(Value::as_str) != Some("ratio") {
        return vec![aborted_issue(field, "Invalid input")];
    }
    let rate_field = format!("{field}.rate");
    let Some(rate) = map.get("rate").and_then(Value::as_f64) else {
        return vec![expected_issue(&rate_field, "number", map.get("rate"))];
    };
    let message = if rate < 0.0 {
        "Too small: expected number to be >=0"
    } else if rate > 1.0 {
        "Too big: expected number to be <=1"
    } else {
        return Vec::new();
    };
    vec![Issue {
        field: rate_field,
        message: message.to_owned(),
        aborted: false,
    }]
}

/// `scorerConfigSchema.sampling`: `{ type: "none" }` or `{ type: "ratio", rate }`.
fn sampling_issues(field: &str, value: &Value) -> Vec<Issue> {
    let none = match value
        .as_object()
        .and_then(|map| map.get("type"))
        .and_then(Value::as_str)
    {
        Some("none") => Vec::new(),
        _ => vec![aborted_issue(field, "Invalid input")],
    };
    let ratio = value.as_object().map_or_else(
        || vec![aborted_issue(field, "Invalid input")],
        |map| ratio_issues(field, map),
    );
    union_outcome(field, vec![none, ratio])
}

/// `scorerConfigSchema`: optional `description` string, optional `sampling`, optional `rules`.
fn scorer_config_issues(field: &str, value: &Value) -> Vec<Issue> {
    let Some(map) = value.as_object() else {
        return vec![expected_issue(field, "object", Some(value))];
    };
    let mut issues = Vec::new();
    if let Some(description) = map.get("description").filter(|value| !value.is_string()) {
        issues.push(expected_issue(
            &format!("{field}.description"),
            "string",
            Some(description),
        ));
    }
    if let Some(sampling) = map.get("sampling") {
        issues.extend(sampling_issues(&format!("{field}.sampling"), sampling));
    }
    if !rules_valid(map) {
        issues.push(aborted_issue(&format!("{field}.rules"), "Invalid input"));
    }
    issues
}

/// `z.record(z.string(), scorerConfigSchema)`: every key's config issues, in key order.
fn scorer_record_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![expected_issue(field, "record", value)];
    };
    map.iter()
        .flat_map(|(key, config)| scorer_config_issues(&format!("{field}.{key}"), config))
        .collect()
}

/// `conditionalFieldSchema(valueSchema)`: the static value, or a list of `{ value, rules? }`.
fn conditional_issues(
    field: &str,
    value: &Value,
    static_issues: fn(&str, Option<&Value>) -> Vec<Issue>,
) -> Vec<Issue> {
    let variants = match value.as_array() {
        Some(variants) => variants
            .iter()
            .enumerate()
            .flat_map(|(index, variant)| {
                variant_issues(&format!("{field}.{index}"), variant, static_issues)
            })
            .collect(),
        None => vec![expected_issue(field, "array", Some(value))],
    };
    union_outcome(field, vec![static_issues(field, Some(value)), variants])
}

fn variant_issues(
    field: &str,
    variant: &Value,
    static_issues: fn(&str, Option<&Value>) -> Vec<Issue>,
) -> Vec<Issue> {
    let Some(map) = variant.as_object() else {
        return vec![expected_issue(field, "object", Some(variant))];
    };
    let mut issues = static_issues(&format!("{field}.value"), map.get("value"));
    if !rules_valid(map) {
        issues.push(aborted_issue(&format!("{field}.rules"), "Invalid input"));
    }
    issues
}

/// `scorers: conditionalFieldSchema(z.record(z.string(), scorerConfigSchema)).optional()`.
fn scorers_issues(body: &Map<String, Value>) -> Vec<Issue> {
    body.get("scorers").map_or_else(Vec::new, |value| {
        conditional_issues("scorers", value, scorer_record_issues)
    })
}

const DURABLE_UNKNOWN_KEYS: &str = "Stored-agent durable configuration only accepts cleanupTimeoutMs. Use createDurableAgent({ agent, ...executionOptions }) for durable execution options.";

/// `durableConfigSchema`: a boolean, or a strict object whose only key is `cleanupTimeoutMs`.
fn durable_issues(body: &Map<String, Value>) -> Vec<Issue> {
    let Some(value) = body.get("durable") else {
        return Vec::new();
    };
    let boolean = if value.is_boolean() {
        Vec::new()
    } else {
        vec![expected_issue("durable", "boolean", Some(value))]
    };
    union_outcome("durable", vec![boolean, durable_object_issues(value)])
}

fn durable_object_issues(value: &Value) -> Vec<Issue> {
    let Some(map) = value.as_object() else {
        return vec![expected_issue("durable", "object", Some(value))];
    };
    let mut issues = Vec::new();
    if let Some(timeout) = map.get("cleanupTimeoutMs") {
        let field = "durable.cleanupTimeoutMs";
        match timeout.as_f64() {
            None => issues.push(expected_issue(field, "number", Some(timeout))),
            Some(ms) if ms.fract() != 0.0 => {
                issues.push(expected_issue(field, "int", Some(timeout)));
            }
            Some(ms) if ms < 0.0 => issues.push(Issue {
                field: field.to_owned(),
                message: "Too small: expected number to be >=0".to_owned(),
                aborted: false,
            }),
            Some(_) => {}
        }
    }
    if map.keys().any(|key| key != "cleanupTimeoutMs") {
        issues.push(Issue {
            field: "durable".to_owned(),
            message: DURABLE_UNKNOWN_KEYS.to_owned(),
            aborted: false,
        });
    }
    issues
}

fn push_issues(issues: &mut Vec<Value>, found: Vec<Issue>) {
    issues.extend(
        found
            .into_iter()
            .map(|issue| serde_json::json!({"field": issue.field, "message": issue.message})),
    );
}

/// `defaultOptionsSchema` (passthrough): the `runId`, `savePerStep`, `maxSteps`,
/// `activeTools`, and `maxProcessorRetries` members, in schema key order.
fn default_options_static(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![expected_issue(field, "object", value)];
    };
    let mut issues = Vec::new();
    if let Some(run_id) = map.get("runId").filter(|value| !value.is_string()) {
        issues.push(expected_issue(
            &format!("{field}.runId"),
            "string",
            Some(run_id),
        ));
    }
    if let Some(save) = map.get("savePerStep").filter(|value| !value.is_boolean()) {
        issues.push(expected_issue(
            &format!("{field}.savePerStep"),
            "boolean",
            Some(save),
        ));
    }
    if let Some(max_steps) = map.get("maxSteps").filter(|value| !value.is_number()) {
        issues.push(expected_issue(
            &format!("{field}.maxSteps"),
            "number",
            Some(max_steps),
        ));
    }
    if let Some(active) = map.get("activeTools") {
        match active.as_array() {
            Some(items) => issues.extend(
                items
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| !item.is_string())
                    .map(|(index, item)| {
                        expected_issue(
                            &format!("{field}.activeTools.{index}"),
                            "string",
                            Some(item),
                        )
                    }),
            ),
            None => issues.push(expected_issue(
                &format!("{field}.activeTools"),
                "array",
                Some(active),
            )),
        }
    }
    if let Some(retries) = map
        .get("maxProcessorRetries")
        .filter(|value| !value.is_number())
    {
        issues.push(expected_issue(
            &format!("{field}.maxProcessorRetries"),
            "number",
            Some(retries),
        ));
    }
    issues
}

/// `defaultOptions: conditionalFieldSchema(defaultOptionsSchema).optional()`.
fn default_options_issues(body: &Map<String, Value>) -> Vec<Issue> {
    body.get("defaultOptions").map_or_else(Vec::new, |value| {
        conditional_issues("defaultOptions", value, default_options_static)
    })
}

/// zod issues for the snapshot config fields of an export or change-request body, in
/// `snapshotConfigSchema` key order. Fields not yet ported here are accepted unchecked:
/// `toolProviders`, `inputProcessors`, `outputProcessors`, `memory`, `workspace`, and the
/// `toolChoice` / `modelSettings` members of `defaultOptions`.
pub(super) fn snapshot_config_issues(body: &Map<String, Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    typed_issue(&mut issues, body, "name", "string", Value::is_string);
    typed_issue(&mut issues, body, "description", "string", Value::is_string);
    union_issue(&mut issues, body, "instructions", instructions_valid);
    union_issue(&mut issues, body, "model", |value| {
        conditional_valid(value, model_config_valid)
    });
    model_list_issues(body, &mut issues);
    union_issue(&mut issues, body, "tools", |value| {
        conditional_valid(value, tool_record_valid)
    });
    push_issues(&mut issues, default_options_issues(body));
    union_issue(&mut issues, body, "workflows", |value| {
        conditional_valid(value, tool_record_valid)
    });
    union_issue(&mut issues, body, "agents", |value| {
        conditional_valid(value, tool_record_valid)
    });
    union_issue(&mut issues, body, "integrationTools", |value| {
        conditional_valid(value, mcp_tools_record_valid)
    });
    union_issue(&mut issues, body, "mcpClients", |value| {
        conditional_valid(value, mcp_tools_record_valid)
    });
    push_issues(&mut issues, scorers_issues(body));
    union_issue(&mut issues, body, "skills", |value| {
        conditional_valid(value, skill_record_valid)
    });
    union_issue(&mut issues, body, "browser", |value| {
        value.is_boolean() || value.is_null() || conditional_valid(value, browser_ref_valid)
    });
    typed_issue(
        &mut issues,
        body,
        "requestContextSchema",
        "record",
        Value::is_object,
    );
    push_issues(&mut issues, durable_issues(body));
    issues
}
