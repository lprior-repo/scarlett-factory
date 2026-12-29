use super::{Catalog, Definition, Issue, issue};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
fn validate_mapping(
    entry: &Value,
    path: &str,
    previous: &HashMap<String, Option<Value>>,
    input_schema: &Value,
    request_context_schema: Option<&Value>,
    issues: &mut Vec<Issue>,
) -> Option<Value> {
    if entry.get("type").and_then(Value::as_str) != Some("mapping") {
        return None;
    }
    let raw = entry
        .get("mapConfig")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Ok(config) = serde_json::from_str::<Value>(raw) else {
        issues.push(issue(
            "invalid-map-config",
            &format!("{path}.mapConfig"),
            "Mapping config must be a JSON object.",
        ));
        return None;
    };
    let Some(config) = config.as_object() else {
        issues.push(issue(
            "invalid-map-config",
            &format!("{path}.mapConfig"),
            "Mapping config must be a JSON object.",
        ));
        return None;
    };
    let mut properties = Map::new();
    for (key, descriptor) in config {
        let descriptor_path = format!("{path}.mapConfig.{key}");
        let Some(descriptor) = descriptor.as_object() else {
            issues.push(issue(
                "invalid-map-config",
                &descriptor_path,
                "Mapping descriptor must be an object.",
            ));
            continue;
        };
        let forms = usize::from(descriptor.contains_key("value"))
            + usize::from(descriptor.get("template").is_some_and(Value::is_string))
            + usize::from(
                descriptor
                    .get("requestContextPath")
                    .is_some_and(Value::is_string),
            )
            + usize::from(descriptor.contains_key("path"));
        if forms != 1 {
            issues.push(issue(
                "invalid-map-config",
                &descriptor_path,
                "Mapping descriptor must define exactly one source.",
            ));
            continue;
        }
        if let Some(value) = descriptor.get("value") {
            properties.insert(key.clone(), schema_for_value(value));
            continue;
        }
        if let Some(template) = descriptor.get("template").and_then(Value::as_str) {
            let syntax_error =
                crate::contracts::workflow_mapping_template::validate_template(template).err();
            if let Some(error) = syntax_error {
                issues.push(issue(
                    "invalid-map-reference",
                    &format!("{descriptor_path}.template"),
                    &error.to_string(),
                ));
            } else if template.contains("{{") {
                issues.push(issue(
                    "invalid-map-reference",
                    &format!("{descriptor_path}.template"),
                    "Templates use ${...} placeholders, not {{...}}.",
                ));
            } else {
                for referenced in
                    crate::contracts::workflow_mapping_template::collect_template_step_ids(template)
                {
                    if !previous.contains_key(referenced) {
                        issues.push(issue(
                            "invalid-map-reference",
                            &format!("{descriptor_path}.template"),
                            "Template references must use an available workflow-local source.",
                        ));
                    }
                }
            }
            properties.insert(key.clone(), json!({"type":"string"}));
            continue;
        }
        if let Some(request_path) = descriptor.get("requestContextPath").and_then(Value::as_str) {
            if !canonical_path(request_path) || request_path.is_empty() {
                issues.push(issue(
                    "invalid-map-config",
                    &format!("{descriptor_path}.requestContextPath"),
                    "Mapping paths must use plain dotted segments.",
                ));
            } else if let Some(schema) = request_context_schema {
                properties.insert(
                    key.clone(),
                    schema_at_path(schema, request_path)
                        .cloned()
                        .unwrap_or(json!({})),
                );
            } else {
                properties.insert(key.clone(), json!({}));
            }
            continue;
        }
        if descriptor.contains_key("path") {
            let Some(path_value) = descriptor.get("path").and_then(Value::as_str) else {
                issues.push(issue(
                    "invalid-map-config",
                    &format!("{descriptor_path}.path"),
                    "Mapping paths must use plain dotted segments.",
                ));
                continue;
            };
            let has_init = descriptor.get("initData").and_then(Value::as_bool) == Some(true);
            let step_ids = descriptor.get("step").map_or_else(Vec::new, |value| {
                value
                    .as_str()
                    .map(|step| vec![step])
                    .or_else(|| {
                        value
                            .as_array()
                            .map(|steps| steps.iter().filter_map(Value::as_str).collect())
                    })
                    .unwrap_or_default()
            });
            let invalid_step = descriptor.get("step").is_some_and(|value| {
                value.as_str().is_some_and(str::is_empty)
                    || value.as_array().is_some_and(|steps| {
                        steps.is_empty()
                            || steps
                                .iter()
                                .any(|step| step.as_str().is_none_or(str::is_empty))
                    })
                    || (!value.is_string() && !value.is_array())
            });
            if invalid_step
                || descriptor
                    .get("initData")
                    .is_some_and(|value| !value.is_boolean())
                || descriptor.get("step").is_some_and(|value| {
                    value.is_array()
                        && value
                            .as_array()
                            .is_some_and(|steps| steps.iter().any(|step| !step.is_string()))
                })
            {
                issues.push(issue(
                    "invalid-map-config",
                    &descriptor_path,
                    "Path mapping step/initData fields have invalid types.",
                ));
                continue;
            }
            if !path_value.is_empty() && !canonical_path(path_value) {
                issues.push(issue(
                    "invalid-map-config",
                    &format!("{descriptor_path}.path"),
                    "Mapping paths must use plain dotted segments.",
                ));
                continue;
            }
            if has_init == !step_ids.is_empty() {
                issues.push(issue(
                    "invalid-map-config",
                    &descriptor_path,
                    "Path mappings must reference exactly one of initData or step.",
                ));
                continue;
            }
            let source_schema = if has_init {
                Some(input_schema)
            } else {
                let missing = step_ids.iter().find(|id| !previous.contains_key(**id));
                if let Some(missing) = missing {
                    issues.push(issue(
                        "invalid-map-reference",
                        &format!("{descriptor_path}.step"),
                        &format!(
                            "Mapping source \"{missing}\" must be a preceding workflow-local step."
                        ),
                    ));
                    continue;
                }
                let schemas: Vec<_> = step_ids
                    .iter()
                    .filter_map(|id| previous.get(*id).and_then(Option::as_ref))
                    .collect();
                match schemas.as_slice() {
                    [] => None,
                    [schema] => Some(*schema),
                    [first, rest @ ..] if rest.iter().all(|schema| *schema == *first) => {
                        Some(*first)
                    }
                    _ => None,
                }
            };
            let selected = source_schema.and_then(|schema| schema_at_path(schema, path_value));
            if source_schema.is_some_and(|schema| schema_at_path(schema, path_value).is_none()) {
                issues.push(issue(
                    "invalid-map-config",
                    &format!("{descriptor_path}.path"),
                    &format!("Path \"{path_value}\" does not exist in the source schema."),
                ));
            }
            properties.insert(key.clone(), selected.cloned().unwrap_or(json!({})));
        }
    }
    Some(
        json!({"type":"object", "properties":properties, "required":properties.keys().collect::<Vec<_>>() }),
    )
}

fn schema_for_value(value: &Value) -> Value {
    match value {
        Value::Null => json!({"type":"null"}),
        Value::Bool(_) => json!({"type":"boolean"}),
        Value::Number(number) => {
            json!({"type":if number.is_i64() || number.is_u64() {"integer"} else {"number"}})
        }
        Value::String(_) => json!({"type":"string"}),
        Value::Array(values) => {
            let mut schema = json!({"type":"array"});
            if let Some(first) = values.first() {
                if values
                    .iter()
                    .all(|value| schema_for_value(value) == schema_for_value(first))
                {
                    schema["items"] = schema_for_value(first);
                }
            }
            schema
        }
        Value::Object(values) => {
            let properties: Map<String, Value> = values
                .iter()
                .map(|(key, value)| (key.clone(), schema_for_value(value)))
                .collect();
            let required: Vec<_> = values.keys().cloned().collect();
            json!({"type":"object", "properties":properties, "required":required})
        }
    }
}

fn schema_at_path<'a>(schema: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() || path == "." {
        return Some(schema);
    }
    path.split('.').try_fold(schema, |current, segment| {
        if current["type"] == "array" {
            static LENGTH: std::sync::LazyLock<Value> =
                std::sync::LazyLock::new(|| json!({"type":"integer","minimum":0}));
            if segment == "length" {
                return Some(&*LENGTH);
            }
            segment.parse::<usize>().ok()?;
            return current.get("items");
        }
        current.get("properties")?.get(segment)
    })
}

fn canonical_path(path: &str) -> bool {
    path.is_empty()
        || path == "."
        || path.split('.').all(|segment| {
            !segment.is_empty()
                && !segment
                    .chars()
                    .any(|character| matches!(character, '[' | ']' | '$'))
        })
}

pub(super) fn infer_graph_schemas(
    member: &Definition<'_>,
    catalog: &Catalog,
    issues: &mut Vec<Issue>,
) {
    let mut current = Some(member.input.clone());
    let mut step_outputs = HashMap::new();
    for (index, entry) in member.graph.iter().enumerate() {
        let path = format!("graph.{index}");
        match entry
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "sleep" | "sleepUntil" => {
                current = current.clone();
            }
            "parallel" | "conditional" => {
                let children = entry
                    .get("steps")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                if entry.get("type").and_then(Value::as_str) == Some("conditional")
                    && let Some(predicates) = entry.get("predicates").and_then(Value::as_array)
                {
                    for (predicate_index, predicate) in predicates.iter().enumerate() {
                        validate_predicate_refs(
                            predicate,
                            &format!("{path}.predicates.{predicate_index}"),
                            member,
                            current.as_ref(),
                            &step_outputs,
                            issues,
                        );
                    }
                }
                let mut properties = Map::new();
                let mut required = Vec::new();
                for (child_index, child) in children.iter().enumerate() {
                    let child_path = format!("{path}.steps.{child_index}");
                    let output = flow_leaf(
                        child,
                        &child_path,
                        current.as_ref(),
                        member,
                        catalog,
                        &step_outputs,
                        true,
                        issues,
                    );
                    if let Some(id) = leaf_id(child) {
                        step_outputs.insert(id.to_owned(), output.clone());
                        if let Some(output) = output {
                            required.push(id.to_owned());
                            properties.insert(id.to_owned(), output);
                        }
                    }
                }
                let mut schema = json!({"type":"object", "properties":properties});
                if entry.get("type").and_then(Value::as_str) == Some("parallel") {
                    schema["required"] = json!(required);
                }
                current = Some(schema);
            }
            "foreach" => {
                if current
                    .as_ref()
                    .and_then(|schema| schema.get("type"))
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind != "array")
                {
                    issues.push(issue(
                        "incompatible-schema",
                        &path,
                        "Foreach input must be a raw array.",
                    ));
                }
                let items = current
                    .as_ref()
                    .and_then(|schema| schema.get("items"))
                    .cloned();
                let output = entry.get("step").and_then(|child| {
                    flow_leaf(
                        child,
                        &format!("{path}.step"),
                        items.as_ref(),
                        member,
                        catalog,
                        &step_outputs,
                        true,
                        issues,
                    )
                });
                if let Some(child) = entry.get("step")
                    && let Some(id) = leaf_id(child)
                {
                    step_outputs.insert(id.to_owned(), output.clone());
                }
                current = output.map(|items| json!({"type":"array", "items":items}));
            }
            "loop" => {
                if let Some(child) = entry.get("step") {
                    let output = flow_leaf(
                        child,
                        &format!("{path}.step"),
                        current.as_ref(),
                        member,
                        catalog,
                        &step_outputs,
                        true,
                        issues,
                    );
                    if let Some(id) = leaf_id(child) {
                        step_outputs.insert(id.to_owned(), output.clone());
                    }
                    let input = step_input_schema(child, catalog);
                    if let (Some(output), Some(input)) = (output.as_ref(), input.as_ref())
                        && schema_compatibility(output, input) == Some(false)
                    {
                        issues.push(issue("incompatible-schema", &format!("{path}.step"), "Loop step output is incompatible with its input for a subsequent iteration."));
                    }
                    current = output;
                    if let Some(predicate) = entry.get("predicate") {
                        validate_predicate_refs(
                            predicate,
                            &format!("{path}.predicate"),
                            member,
                            current.as_ref(),
                            &step_outputs,
                            issues,
                        );
                    }
                }
            }
            _ => {
                current = flow_leaf(
                    entry,
                    &path,
                    current.as_ref(),
                    member,
                    catalog,
                    &step_outputs,
                    false,
                    issues,
                )
            }
        }
        if let Some(id) = entry
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            step_outputs.insert(id.to_owned(), current.clone());
        } else if let Some(id) = leaf_id(entry) {
            step_outputs.insert(id.to_owned(), current.clone());
        }
    }
    if current
        .as_ref()
        .is_some_and(|schema| schema_compatibility(schema, member.output) == Some(false))
    {
        issues.push(issue(
            "incompatible-schema",
            "outputSchema",
            "Workflow output schema is incompatible with the final step output.",
        ));
    }
}

fn leaf_id(entry: &Value) -> Option<&str> {
    entry.get("id").and_then(Value::as_str).or_else(|| {
        entry
            .get("step")
            .and_then(|step| step.get("id"))
            .and_then(Value::as_str)
    })
}

fn step_input_schema(entry: &Value, catalog: &Catalog) -> Option<Value> {
    match entry.get("type").and_then(Value::as_str) {
        Some("agent") => Some(
            json!({"type":"object","properties":{"prompt":{"type":"string"}},"required":["prompt"]}),
        ),
        Some("tool") => entry
            .get("toolId")
            .and_then(Value::as_str)
            .and_then(|id| catalog.tools.get(id))
            .and_then(|schemas| schemas.0.clone()),
        Some("workflow") => entry
            .get("workflowId")
            .and_then(Value::as_str)
            .and_then(|id| catalog.workflows.get(id))
            .map(|schemas| schemas.0.clone()),
        _ => None,
    }
}

fn step_output_schema(entry: &Value, catalog: &Catalog) -> Option<Value> {
    match entry.get("type").and_then(Value::as_str) {
        Some("agent") => entry.get("outputSchema").cloned().or_else(|| Some(json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}))),
        Some("tool") => entry.get("toolId").and_then(Value::as_str).and_then(|id| catalog.tools.get(id)).and_then(|schemas| schemas.1.clone()),
        Some("classifier") => entry.get("classifierId").and_then(Value::as_str)
            .and_then(|id| catalog.classifier_schemas.get(id).cloned())
            .or_else(|| Some(json!({"type":"object","properties":{"answers":{"type":"object","additionalProperties":true},"usage":{"type":"object","additionalProperties":true}},"required":["answers","usage"]}))),
        Some("workflow") => entry.get("workflowId").and_then(Value::as_str).and_then(|id| catalog.workflows.get(id)).map(|schemas| schemas.1.clone()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn flow_leaf(
    entry: &Value,
    path: &str,
    incoming: Option<&Value>,
    member: &Definition<'_>,
    catalog: &Catalog,
    step_outputs: &HashMap<String, Option<Value>>,
    container: bool,
    issues: &mut Vec<Issue>,
) -> Option<Value> {
    match entry.get("type").and_then(Value::as_str) {
        Some("mapping") if !container => validate_mapping(
            entry,
            path,
            step_outputs,
            member.input,
            member.request_context,
            issues,
        ),
        Some("mapping") => None,
        Some("step") => None,
        Some("sleep" | "sleepUntil") => incoming.cloned(),
        Some("agent" | "tool" | "workflow") => {
            if let (Some(incoming), Some(expected)) = (incoming, step_input_schema(entry, catalog))
                && schema_compatibility(incoming, &expected) == Some(false)
            {
                issues.push(issue(
                    "incompatible-schema",
                    path,
                    "Step input is incompatible with the preceding workflow output.",
                ));
            }
            step_output_schema(entry, catalog)
        }
        Some("classifier") => step_output_schema(entry, catalog),
        _ => None,
    }
}

fn validate_predicate_refs(
    predicate: &Value,
    path: &str,
    member: &Definition<'_>,
    incoming: Option<&Value>,
    step_outputs: &HashMap<String, Option<Value>>,
    issues: &mut Vec<Issue>,
) {
    let Some(object) = predicate.as_object() else {
        return;
    };
    if let Some(args) = object.get("args").and_then(Value::as_array) {
        for (index, child) in args.iter().enumerate() {
            validate_predicate_refs(
                child,
                &format!("{path}.args.{index}"),
                member,
                incoming,
                step_outputs,
                issues,
            );
        }
    }
    if let Some(child) = object.get("arg") {
        validate_predicate_refs(
            child,
            &format!("{path}.arg"),
            member,
            incoming,
            step_outputs,
            issues,
        );
    }
    let op = object.get("op").and_then(Value::as_str).unwrap_or_default();
    let operands: &[&str] = match op {
        "exists" | "notExists" => &["path"],
        "truthy" | "falsy" | "in" | "notIn" => &["value"],
        "eq" | "ne" | "lt" | "lte" | "gt" | "gte" => &["left", "right"],
        _ => &[],
    };
    for field in operands {
        if let Some(path_value) = object.get(*field).and_then(Value::as_str) {
            check_predicate_schema_path(
                path_value,
                &format!("{path}.{field}"),
                member,
                incoming,
                step_outputs,
                issues,
            );
        } else if let Some(path_value) = object
            .get(*field)
            .and_then(|operand| operand.get("path"))
            .and_then(Value::as_str)
        {
            check_predicate_schema_path(
                path_value,
                &format!("{path}.{field}.path"),
                member,
                incoming,
                step_outputs,
                issues,
            );
        }
    }
}

fn check_predicate_schema_path(
    raw_path: &str,
    issue_path: &str,
    member: &Definition<'_>,
    incoming: Option<&Value>,
    step_outputs: &HashMap<String, Option<Value>>,
    issues: &mut Vec<Issue>,
) {
    if !canonical_path(raw_path) {
        issues.push(issue("invalid-predicate-reference", issue_path, "Predicate paths must use plain dotted segments rooted at initData, inputData, stepResults, or state."));
        return;
    }
    let mut segments = raw_path.split('.');
    let root = segments.next().unwrap_or_default();
    let remaining = segments.collect::<Vec<_>>();
    let (schema, path) = match root {
        "initData" => (Some(member.input), remaining.join(".")),
        "inputData" => (incoming, remaining.join(".")),
        "state" => (member.state, remaining.join(".")),
        "stepResults" => {
            let Some(id) = remaining.first() else {
                issues.push(issue(
                    "invalid-predicate-reference",
                    issue_path,
                    "Predicate stepResults paths must include a preceding top-level step id.",
                ));
                return;
            };
            let Some(schema) = step_outputs.get(*id) else {
                issues.push(issue(
                    "invalid-predicate-reference",
                    issue_path,
                    &format!(
                        "Predicate step result \"{id}\" must reference a preceding top-level step."
                    ),
                ));
                return;
            };
            (
                schema.as_ref(),
                remaining
                    .iter()
                    .skip(1)
                    .copied()
                    .collect::<Vec<_>>()
                    .join("."),
            )
        }
        _ => {
            issues.push(issue(
                "invalid-predicate-reference",
                issue_path,
                "Predicate paths must be rooted at initData, inputData, stepResults, or state.",
            ));
            return;
        }
    };
    if !path.is_empty()
        && schema.is_some_and(|schema| {
            schema.get("type").and_then(Value::as_str).is_some()
                && schema_at_path(schema, &path).is_none()
        })
    {
        issues.push(issue(
            "invalid-predicate-reference",
            issue_path,
            &format!("Predicate path \"{raw_path}\" does not exist in the known schema."),
        ));
    }
}

fn schema_compatibility(source: &Value, destination: &Value) -> Option<bool> {
    let source = source.as_object()?;
    let destination = destination.as_object()?;
    let source_type = source.get("type")?.as_str()?;
    let destination_type = destination.get("type")?.as_str()?;
    let numeric = matches!(
        (source_type, destination_type),
        ("integer", "number") | ("number", "integer")
    );
    if source_type != destination_type && !numeric {
        return Some(false);
    }
    if destination_type == "array" {
        return schema_compatibility(source.get("items")?, destination.get("items")?);
    }
    if destination_type != "object" {
        return Some(true);
    }
    let source_properties = source.get("properties").and_then(Value::as_object);
    let destination_properties = destination.get("properties").and_then(Value::as_object);
    let required = destination.get("required").and_then(Value::as_array);
    if let Some(required) = required {
        for key in required.iter().filter_map(Value::as_str) {
            if !source_properties.is_some_and(|properties| properties.contains_key(key)) {
                return Some(false);
            }
        }
    }
    if let (Some(source_properties), Some(destination_properties)) =
        (source_properties, destination_properties)
    {
        for (key, destination_child) in destination_properties {
            if let Some(source_child) = source_properties.get(key)
                && schema_compatibility(source_child, destination_child) == Some(false)
            {
                return Some(false);
            }
        }
    }
    Some(true)
}

#[cfg(test)]
mod tests {
    use super::super::prepare;
    use serde_json::json;

    fn registry() -> serde_json::Value {
        json!({"agents":{"worker":{}}})
    }

    #[test]
    fn sleep_output_is_available_to_a_downstream_mapping() {
        let definition = json!({"id":"workflow","inputSchema":{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]},"outputSchema":{"type":"object","properties":{"result":{"type":"string"}},"required":["result"]},"graph":[{"type":"sleep","id":"pause","duration":1},{"type":"mapping","id":"mapped","mapConfig":"{\"result\":{\"path\":\"value\",\"step\":\"pause\"}}"}]});
        assert!(
            prepare(&definition, &registry(), None)
                .unwrap()
                .finish()
                .is_ok()
        );
    }

    #[test]
    fn parallel_container_output_is_named_for_downstream_mapping() {
        let definition = json!({"id":"workflow","inputSchema":{"type":"object","properties":{"prompt":{"type":"string"}},"required":["prompt"]},"outputSchema":{"type":"object","properties":{"result":{"type":"string"}},"required":["result"]},"graph":[{"type":"parallel","id":"branches","steps":[{"type":"agent","id":"worker_result","agentId":"worker","outputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}}]},{"type":"mapping","id":"mapped","mapConfig":"{\"result\":{\"path\":\"worker_result.text\",\"step\":\"branches\"}}"}]});
        prepare(&definition, &registry(), None)
            .unwrap()
            .finish()
            .unwrap_or_else(|error| panic!("parallel mapping fixture failed: {error}"));
    }

    #[test]
    fn parallel_child_input_mismatch_is_reported() {
        let definition = json!({"id":"workflow","inputSchema":{"type":"string"},"outputSchema":{"type":"object","properties":{},"required":[]},"graph":[{"type":"parallel","steps":[{"type":"agent","id":"worker_result","agentId":"worker","outputSchema":{"type":"string"}}]}]});
        let error = prepare(&definition, &registry(), None)
            .unwrap()
            .finish()
            .unwrap_err();
        assert!(error.contains("[incompatible-schema] graph.0.steps.0"));
    }

    #[test]
    fn conditional_outputs_are_optional() {
        let definition = json!({"id":"workflow",            "inputSchema":{"type":"object","properties":{"prompt":{"type":"string"}},"required":["prompt"]},
            "outputSchema":{"type":"object","properties":{"worker_result":{"type":"string"}}},"graph":[{"type":"conditional","steps":[{"type":"agent","id":"worker_result","agentId":"worker","outputSchema":{"type":"string"}}],"predicates":[{"op":"truthy","value":{"path":"inputData"}}]}]});
        prepare(&definition, &registry(), None)
            .unwrap()
            .finish()
            .unwrap_or_else(|error| panic!("conditional fixture failed: {error}"));
    }

    #[test]
    fn nested_literal_mapping_schema_supports_downstream_path() {
        let definition = json!({
            "id":"workflow",
            "inputSchema":{"type":"object"},
            "outputSchema":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]},
            "graph":[
                {"type":"mapping","id":"literal","mapConfig":"{\"value\":{\"value\":{\"name\":\"Alice\"}}}"},
                {"type":"mapping","id":"projected","mapConfig":"{\"name\":{\"path\":\"value.name\",\"step\":\"literal\"}}"}
            ]
        });
        prepare(&definition, &registry(), None)
            .unwrap()
            .finish()
            .unwrap_or_else(|error| panic!("conditional fixture failed: {error}"));
    }

    fn mapping_source_definition(
        step: serde_json::Value,
        init_data: Option<bool>,
    ) -> serde_json::Value {
        let mut descriptor = serde_json::Map::new();
        descriptor.insert("path".to_owned(), json!("value"));
        if let Some(init_data) = init_data {
            descriptor.insert("initData".to_owned(), json!(init_data));
        }
        descriptor.insert("step".to_owned(), step);
        json!({
            "id":"workflow",
            "inputSchema":{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]},
            "outputSchema":{"type":"object","properties":{"out":{"type":"string"}},"required":["out"]},
            "graph":[
                {"type":"sleep","id":"pause","duration":1},
                {"type":"sleep","id":"pause2","duration":1},
                {"type":"mapping","id":"mapped","mapConfig":serde_json::Value::Object([("out".to_owned(), serde_json::Value::Object(descriptor))].into_iter().collect()).to_string()}
            ]
        })
    }

    #[test]
    fn mapping_accepts_explicit_init_data_and_nonempty_step_arrays() {
        let init_data = json!({
            "id":"workflow","inputSchema":{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]},
            "outputSchema":{"type":"object","properties":{"out":{"type":"string"}},"required":["out"]},
            "graph":[{"type":"mapping","id":"mapped","mapConfig":"{\"out\":{\"path\":\"value\",\"initData\":true}}"}]
        });
        assert!(
            prepare(&init_data, &registry(), None)
                .unwrap()
                .finish()
                .is_ok()
        );
        let definition = mapping_source_definition(json!(["pause", "pause2"]), None);
        assert!(
            prepare(&definition, &registry(), None)
                .unwrap()
                .finish()
                .is_ok()
        );
    }

    #[test]
    fn mapping_rejects_empty_or_invalid_step_arrays() {
        for step in [json!([]), json!(["pause", ""]), json!(["pause", 7])] {
            let definition = mapping_source_definition(step, None);
            let error = prepare(&definition, &registry(), None)
                .unwrap()
                .finish()
                .unwrap_err();
            assert!(
                error.contains("[invalid-map-config] graph.2.mapConfig.out"),
                "{error}"
            );
        }
    }
}
