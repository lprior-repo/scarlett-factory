use super::{Issue, issue};
use crate::contracts::workflow_dynamic_graph::is_single_step;
use crate::contracts::workflow_recovery::{timer_duration_from_ms, timer_duration_until};
use chrono::Utc;
use serde_json::{Map, Value};

fn is_admitted_container_leaf(entry: &Value, native_parallel: bool) -> bool {
    is_single_step(entry)
        || (native_parallel
            && matches!(
                entry.get("type").and_then(Value::as_str),
                Some("sleep" | "sleepUntil")
            ))
}

pub(super) fn validate_entry(
    entry: &Value,
    path: &str,
    top_level: bool,
    issues: &mut Vec<Issue>,
    native: bool,
) {
    let Some(object) = entry.as_object() else {
        issues.push(issue(
            "invalid-entry",
            path,
            "Graph entry must be an object.",
        ));
        return;
    };
    let Some(kind) = object.get("type").and_then(Value::as_str) else {
        issues.push(issue(
            "invalid-entry",
            path,
            "Graph entry must have a string type.",
        ));
        return;
    };
    let required_string = |field: &str| {
        object
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty())
    };
    if !matches!(kind, "parallel" | "conditional" | "loop" | "foreach") {
        for key in object.keys() {
            let allowed = match kind {
                "agent" => &[
                    "type",
                    "id",
                    "agentId",
                    "description",
                    "outputSchema",
                    "options",
                ][..],
                "tool" => &[
                    "type",
                    "id",
                    "toolId",
                    "description",
                    "options",
                    "inputSchema",
                    "outputSchema",
                ][..],
                "classifier" => &["type", "id", "classifierId", "description", "options"][..],
                "workflow" => &["type", "id", "workflowId", "description", "options"][..],
                "mapping" => &["type", "id", "mapConfig", "description", "metadata"][..],
                "sleep" => &["type", "id", "duration"][..],
                "sleepUntil" => &["type", "id", "date"][..],
                _ => &[][..],
            };
            if !allowed.contains(&key.as_str()) {
                issues.push(issue(
                    "invalid-entry",
                    &format!("{path}.{key}"),
                    "Graph entry contains an unrecognized field.",
                ));
            }
        }
    }
    match kind {
        "agent" => check_strings(object, path, &["id", "agentId"], issues),
        "tool" => check_strings(object, path, &["id", "toolId"], issues),
        "classifier" => check_strings(object, path, &["id", "classifierId"], issues),
        "workflow" => check_strings(object, path, &["id", "workflowId"], issues),
        "mapping" => {
            check_strings(object, path, &["id", "mapConfig"], issues);
            if !top_level {
                issues.push(issue(
                    "invalid-map-placement",
                    path,
                    "Persisted mapping steps must be top-level workflow entries.",
                ));
            }
        }
        "parallel" | "conditional" => {
            for key in ["steps", "predicates"] {
                if object.get(key).is_some_and(|value| !value.is_array()) {
                    issues.push(issue(
                        if key == "steps" {
                            "invalid-entry"
                        } else {
                            "invalid-conditional"
                        },
                        &format!("{path}.{key}"),
                        &format!("Container {key} must be an array."),
                    ));
                }
            }
            if object.get("id").is_some_and(|id| !id.is_string()) {
                issues.push(issue(
                    "invalid-entry",
                    &format!("{path}.id"),
                    "Container id must be a string.",
                ));
            }
            if object.get("id").and_then(Value::as_str) == Some("") {
                issues.push(issue(
                    "missing-step-id",
                    &format!("{path}.id"),
                    "Entry id must not be empty when supplied.",
                ));
            }
            for key in object.keys() {
                if ![
                    "type",
                    "id",
                    "description",
                    "metadata",
                    "steps",
                    "predicates",
                ]
                .contains(&key.as_str())
                {
                    issues.push(issue(
                        "invalid-entry",
                        &format!("{path}.{key}"),
                        "Container entry contains an unrecognized field.",
                    ));
                }
            }
            let Some(children) = object.get("steps").and_then(Value::as_array) else {
                issues.push(issue(
                    "invalid-entry",
                    &format!("{path}.steps"),
                    "Container steps must be an array.",
                ));
                return;
            };
            if kind == "parallel" && children.is_empty() {
                issues.push(issue(
                    "invalid-parallel",
                    &format!("{path}.steps"),
                    "parallel steps cannot be empty.",
                ));
            }
            if kind == "conditional" {
                if let Some(predicates) = object.get("predicates").and_then(Value::as_array) {
                    if predicates.is_empty() || children.is_empty() {
                        issues.push(issue(
                            "invalid-conditional",
                            &format!("{path}.steps"),
                            "conditional steps cannot be empty.",
                        ));
                    }
                    if predicates.len() != children.len() {
                        issues.push(issue(
                            "invalid-conditional",
                            path,
                            "Conditional steps and predicates must be aligned.",
                        ));
                    }
                    for (predicate_index, predicate) in predicates.iter().enumerate() {
                        validate_predicate_shape(
                            predicate,
                            &format!("{path}.predicates.{predicate_index}"),
                            issues,
                        );
                    }
                } else {
                    issues.push(issue(
                        "invalid-conditional",
                        path,
                        "Conditional entries must use declarative predicates.",
                    ));
                }
            }
            for (index, child) in children.iter().enumerate() {
                let child_path = format!("{path}.steps.{index}");

                if !is_admitted_container_leaf(child, native && kind == "parallel") {
                    issues.push(issue(
                        "invalid-entry",
                        &child_path,
                        "Container children must be single-step entries.",
                    ));
                }
                validate_entry(child, &child_path, false, issues, native);
            }
        }
        "foreach" | "loop" => {
            if kind == "foreach" && object.get("opts").is_some_and(|opts| !opts.is_object()) {
                issues.push(issue(
                    "invalid-entry",
                    &format!("{path}.opts"),
                    "Foreach opts must be an object.",
                ));
            }
            if kind == "loop"
                && object
                    .get("loopType")
                    .is_some_and(|loop_type| !loop_type.is_string())
            {
                issues.push(issue(
                    "invalid-loop",
                    &format!("{path}.loopType"),
                    "Loop type must be dowhile or dountil.",
                ));
            }
            for key in object.keys() {
                let allowed = if kind == "foreach" {
                    [
                        "type",
                        "id",
                        "description",
                        "metadata",
                        "step",
                        "opts",
                        "predicate",
                    ]
                } else {
                    [
                        "type",
                        "id",
                        "description",
                        "metadata",
                        "step",
                        "loopType",
                        "predicate",
                    ]
                };
                if !allowed.contains(&key.as_str()) {
                    issues.push(issue(
                        "invalid-entry",
                        &format!("{path}.{key}"),
                        "Container entry contains an unrecognized field.",
                    ));
                }
            }
            if object.get("id").is_some_and(|id| !id.is_string()) {
                issues.push(issue(
                    "invalid-entry",
                    &format!("{path}.id"),
                    "Container id must be a string.",
                ));
            }
            if object.get("id").and_then(Value::as_str) == Some("") {
                issues.push(issue(
                    "missing-step-id",
                    &format!("{path}.id"),
                    "Entry id must not be empty when supplied.",
                ));
            }
            let Some(child) = object.get("step") else {
                issues.push(issue(
                    "invalid-entry",
                    &format!("{path}.step"),
                    "Container step is required.",
                ));
                return;
            };
            let child_type = child.get("type").and_then(Value::as_str);
            let supported_child = if kind == "foreach" {
                matches!(child_type, Some("agent" | "tool" | "workflow"))
            } else {
                matches!(
                    child_type,
                    Some("agent" | "tool" | "classifier" | "workflow")
                )
            };
            if !supported_child {
                issues.push(issue(
                    "invalid-entry",
                    &format!("{path}.step"),
                    "Unsupported control-flow body entry.",
                ));
            }
            validate_entry(child, &format!("{path}.step"), false, issues, native);

            if kind == "foreach" {
                if let Some(concurrency) = entry.pointer("/opts/concurrency")
                    && !concurrency.as_u64().is_some_and(|value| value > 0)
                {
                    issues.push(issue(
                        "invalid-foreach",
                        &format!("{path}.opts.concurrency"),
                        "Concurrency must be a positive integer.",
                    ));
                }
            } else {
                let Some(loop_type) = object.get("loopType").and_then(Value::as_str) else {
                    issues.push(issue(
                        "invalid-loop",
                        &format!("{path}.loopType"),
                        "Loop type must be dowhile or dountil.",
                    ));
                    return;
                };
                if !matches!(loop_type, "dowhile" | "dountil") {
                    issues.push(issue(
                        "invalid-loop",
                        &format!("{path}.loopType"),
                        "Loop type must be dowhile or dountil.",
                    ));
                }
                if let Some(predicate) = object.get("predicate") {
                    validate_predicate_shape(predicate, &format!("{path}.predicate"), issues);
                } else {
                    issues.push(issue(
                        "invalid-loop",
                        path,
                        "Loop entries must use a declarative predicate.",
                    ));
                }
            }
        }
        "sleep" => {
            check_strings(object, path, &["id"], issues);
            if object
                .get("duration")
                .and_then(Value::as_f64)
                .is_none_or(|duration| timer_duration_from_ms(duration).is_err())
            {
                issues.push(issue(
                    "invalid-entry",
                    &format!("{path}.duration"),
                    "Sleep duration must be a non-negative number.",
                ));
            }
        }
        "sleepUntil" => {
            for key in ["description", "metadata"] {
                if object.contains_key(key) {
                    issues.push(issue(
                        "invalid-entry",
                        &format!("{path}.{key}"),
                        "Sleep entry contains an unrecognized field.",
                    ));
                }
            }
            check_strings(object, path, &["id", "date"], issues);
            if let Some(date) = object.get("date").and_then(Value::as_str)
                && !date.is_empty()
                && timer_duration_until(date, Utc::now()).is_err()
            {
                issues.push(issue(
                    "invalid-entry",
                    &format!("{path}.date"),
                    "Sleep-until date must be a valid RFC3339 timestamp.",
                ));
            }
        }
        _ => issues.push(issue(
            "invalid-entry",
            path,
            &format!("Unsupported graph entry type \"{kind}\"."),
        )),
    }
    if kind == "agent"
        && object
            .get("outputSchema")
            .is_some_and(|schema| !schema.is_object())
    {
        issues.push(issue(
            "invalid-entry",
            &format!("{path}.outputSchema"),
            "Agent outputSchema must be an object.",
        ));
    }
    if kind == "workflow" && !required_string("workflowId") {
        issues.push(issue(
            "invalid-entry",
            &format!("{path}.workflowId"),
            "Workflow id must be a non-empty string.",
        ));
    }
}

fn check_strings(
    object: &Map<String, Value>,
    path: &str,
    fields: &[&str],
    issues: &mut Vec<Issue>,
) {
    for field in fields {
        if !object
            .get(*field)
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty())
        {
            issues.push(issue(
                "invalid-entry",
                &format!("{path}.{field}"),
                "Required string must be non-empty.",
            ));
        }
    }
}

fn validate_predicate_shape(predicate: &Value, path: &str, issues: &mut Vec<Issue>) {
    let Some(object) = predicate.as_object() else {
        issues.push(issue(
            "invalid-predicate-reference",
            path,
            "Predicate must be a declarative object.",
        ));
        return;
    };
    let allowed = match object.get("op").and_then(Value::as_str) {
        Some("and" | "or") => &["op", "args"][..],
        Some("not") => &["op", "arg"][..],
        Some("exists" | "notExists") => &["op", "path"][..],
        Some("truthy" | "falsy") => &["op", "value"][..],
        Some("in" | "notIn") => &["op", "value", "set"][..],
        Some("eq" | "ne" | "lt" | "lte" | "gt" | "gte") => &["op", "left", "right"][..],
        _ => &[],
    };
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            issues.push(issue(
                "invalid-predicate-reference",
                &format!("{path}.{key}"),
                "Predicate contains an unrecognized field.",
            ));
        }
    }
    let Some(op) = object.get("op").and_then(Value::as_str) else {
        issues.push(issue(
            "invalid-predicate-reference",
            path,
            "Predicate must have an operation.",
        ));
        return;
    };
    match op {
        "and" | "or" => match object.get("args").and_then(Value::as_array) {
            Some(args) if !args.is_empty() => args.iter().enumerate().for_each(|(index, item)| {
                validate_predicate_shape(item, &format!("{path}.args.{index}"), issues)
            }),
            _ => issues.push(issue(
                "invalid-predicate-reference",
                &format!("{path}.args"),
                "Predicate args must be a non-empty array.",
            )),
        },
        "not" => match object.get("arg") {
            Some(arg) => validate_predicate_shape(arg, &format!("{path}.arg"), issues),
            None => issues.push(issue(
                "invalid-predicate-reference",
                &format!("{path}.arg"),
                "Not predicate requires an argument.",
            )),
        },
        "exists" | "notExists" => {
            check_predicate_path(object.get("path"), &format!("{path}.path"), issues)
        }
        "truthy" | "falsy" => {
            check_path_or_literal(object.get("value"), &format!("{path}.value"), issues)
        }
        "in" | "notIn" => {
            check_path_or_literal(object.get("value"), &format!("{path}.value"), issues);
            if !object
                .get("set")
                .and_then(Value::as_array)
                .is_some_and(|values| !values.is_empty())
            {
                issues.push(issue(
                    "invalid-predicate-reference",
                    &format!("{path}.set"),
                    "Predicate set must be a non-empty array.",
                ));
            }
        }
        "eq" | "ne" | "lt" | "lte" | "gt" | "gte" => {
            check_path_or_literal(object.get("left"), &format!("{path}.left"), issues);
            check_path_or_literal(object.get("right"), &format!("{path}.right"), issues);
        }
        _ => issues.push(issue(
            "invalid-predicate-reference",
            &format!("{path}.op"),
            "Unsupported predicate operation.",
        )),
    }
}

fn check_path_or_literal(value: Option<&Value>, path: &str, issues: &mut Vec<Issue>) {
    let Some(object) = value.and_then(Value::as_object) else {
        issues.push(issue(
            "invalid-predicate-reference",
            path,
            "Predicate operand must be a path or literal.",
        ));
        return;
    };
    if object.len() != 1 {
        issues.push(issue(
            "invalid-predicate-reference",
            path,
            "Predicate operand must contain exactly one path or literal.",
        ));
        return;
    }
    if object.get("path").is_some() {
        check_predicate_path(object.get("path"), &format!("{path}.path"), issues);
    } else if !object.get("literal").is_some_and(|value| {
        value.is_string() || value.is_number() || value.is_boolean() || value.is_null()
    }) {
        issues.push(issue(
            "invalid-predicate-reference",
            path,
            "Predicate operand must be a path or scalar literal.",
        ));
    }
}

fn check_predicate_path(value: Option<&Value>, path: &str, issues: &mut Vec<Issue>) {
    if !value
        .and_then(Value::as_str)
        .is_some_and(|value| !value.is_empty())
    {
        issues.push(issue(
            "invalid-predicate-reference",
            path,
            "Predicate path must be non-empty.",
        ));
    }
}

pub(super) fn validate_schema(schema: &Value, path: &str, issues: &mut Vec<Issue>) {
    let Some(object) = schema.as_object() else {
        issues.push(issue(
            "unsupported-schema-keyword",
            path,
            "Schema must be a JSON Schema object.",
        ));
        return;
    };
    for keyword in [
        "oneOf",
        "anyOf",
        "allOf",
        "not",
        "$ref",
        "patternProperties",
        "discriminator",
    ] {
        if object.contains_key(keyword) {
            issues.push(issue(
                "unsupported-schema-keyword",
                path,
                &format!(
                    "Dynamic workflow schema uses unsupported JSON Schema keyword \"{keyword}\"."
                ),
            ));
        }
    }
    if let Some(schema_type) = object.get("type") {
        let supported = |kind: &str| {
            matches!(
                kind,
                "object" | "array" | "string" | "number" | "integer" | "boolean" | "null"
            )
        };
        let accepted = schema_type.as_str().is_some_and(supported)
            || schema_type.as_array().is_some_and(|values| {
                !values.is_empty()
                    && values
                        .iter()
                        .all(|value| value.as_str().is_some_and(supported))
            });
        if !accepted {
            issues.push(issue(
                "unsupported-schema-keyword",
                path,
                "JSON Schema uses an unsupported type.",
            ));
        }
    }
    if object.get("const").is_some_and(|value| {
        !(value.is_string() || value.is_number() || value.is_boolean() || value.is_null())
    }) {
        issues.push(issue(
            "unsupported-schema-keyword",
            path,
            "Only primitive JSON Schema const values are supported.",
        ));
    }
    if let Some(values) = object.get("enum").and_then(Value::as_array)
        && values.iter().any(|value| {
            !(value.is_string() || value.is_number() || value.is_boolean() || value.is_null())
        })
    {
        issues.push(issue(
            "unsupported-schema-keyword",
            path,
            "Only primitive JSON Schema enum values are supported.",
        ));
    }
    if object.get("items").is_some_and(Value::is_array) {
        issues.push(issue(
            "unsupported-schema-keyword",
            path,
            "Tuple-form JSON Schema items are not supported.",
        ));
    }
    for (keyword, child) in object {
        match keyword.as_str() {
            "properties" if child.is_object() => {
                if let Some(properties) = child.as_object() {
                    for (key, schema) in properties {
                        validate_schema(
                            schema,
                            &format!("{path}/properties/{}", pointer_escape(key)),
                            issues,
                        );
                    }
                }
            }
            "items" if child.is_object() => {
                validate_schema(child, &format!("{path}/items"), issues)
            }
            "additionalProperties" if child.is_object() => {
                validate_schema(child, &format!("{path}/additionalProperties"), issues)
            }
            _ => {}
        }
    }
}

fn pointer_escape(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod timer_preflight_tests {
    use crate::workflows::prepare;
    use serde_json::{Value, json};

    fn finish(entry: Value) -> Result<(), String> {
        let config = json!({
            "id": "workflow",
            "inputSchema": {},
            "outputSchema": {},
            "graph": [entry]
        });
        prepare(&config, &json!({"agents": {}}), None)?
            .finish()
            .map(|_| ())
    }

    #[test]
    fn sleep_preflight_matches_runtime_millisecond_conversion() {
        assert!(finish(json!({"type": "sleep", "id": "pause", "duration": 0.5})).is_ok());
        for duration in [json!(-1), json!(f64::MAX)] {
            assert!(finish(json!({"type": "sleep", "id": "pause", "duration": duration})).is_err());
        }
    }

    #[test]
    fn sleep_until_preflight_requires_rfc3339_and_accepts_past_dates() {
        assert!(
            finish(json!({
                "type": "sleepUntil",
                "id": "pause-until",
                "date": "2000-01-01T00:00:00.000Z"
            }))
            .is_ok()
        );
        assert!(
            finish(json!({
            "type": "sleepUntil",
            "id": "pause-until",
            "date": "2024-02-30T00:00:00Z"
            }))
            .is_err()
        );
    }
}

#[cfg(test)]
mod concurrency_tests {
    use super::{Issue, validate_entry};
    use serde_json::{Value, json};

    fn foreach_issues(concurrency: Value) -> Vec<Issue> {
        let entry = json!({
            "type": "foreach",
            "step": {"type": "agent", "id": "child", "agentId": "worker"},
            "opts": {"concurrency": concurrency}
        });
        let mut issues = Vec::new();
        validate_entry(&entry, "graph.0", true, &mut issues, true);
        issues
    }

    #[test]
    fn timers_require_native_parallel_admission() {
        for timer in [
            json!({"type": "sleep", "id": "pause", "duration": 0}),
            json!({"type": "sleepUntil", "id": "pause-until", "date": "2000-01-01T00:00:00Z"}),
        ] {
            let entry = json!({"type": "parallel", "steps": [timer]});
            let mut legacy_issues = Vec::new();
            validate_entry(&entry, "graph.0", true, &mut legacy_issues, false);
            assert!(
                legacy_issues
                    .iter()
                    .any(|issue| issue.code == "invalid-entry")
            );
            let mut native_issues = Vec::new();
            validate_entry(&entry, "graph.0", true, &mut native_issues, true);
            assert!(native_issues.is_empty());
        }
    }

    #[test]
    fn positive_unsigned_concurrency_including_u64_max_is_admitted() {
        for concurrency in [json!(1), json!(33), json!(u64::MAX)] {
            assert!(foreach_issues(concurrency).is_empty());
        }
    }

    #[test]
    fn nonpositive_and_fractional_concurrency_is_rejected() {
        for concurrency in [json!(0), json!(-1), json!(1.5)] {
            let issues = foreach_issues(concurrency);
            assert!(issues.iter().any(|issue| {
                issue.code == "invalid-foreach" && issue.path == "graph.0.opts.concurrency"
            }));
        }
    }
}
