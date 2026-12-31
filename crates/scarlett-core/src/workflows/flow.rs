use super::{Definition, Issue, issue};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(PartialEq, Eq)]
enum Schema {
    Json(Value),
    Object(HashMap<String, Rc<Schema>>),
}

impl Schema {
    fn json(value: Value) -> Rc<Self> {
        Rc::new(Self::Json(value))
    }

    fn at_path(self: &Rc<Self>, path: &str) -> Option<Rc<Self>> {
        if path.is_empty() || path == "." {
            return Some(Rc::clone(self));
        }
        match self.as_ref() {
            Self::Json(schema) => schema_at_path(schema, path).cloned().map(Self::json),
            Self::Object(properties) => {
                let (field, rest) = path.split_once('.').unwrap_or((path, ""));
                properties.get(field)?.at_path(rest)
            }
        }
    }

    fn compatible(&self, destination: &Value) -> Option<bool> {
        match self {
            Self::Json(schema) => schema_compatibility(schema, destination),
            Self::Object(properties) => {
                if destination.get("type")?.as_str()? != "object" {
                    return Some(false);
                }
                if let Some(required) = destination.get("required").and_then(Value::as_array)
                    && required
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|key| !properties.contains_key(key))
                {
                    return Some(false);
                }
                if let Some(fields) = destination.get("properties").and_then(Value::as_object) {
                    for (key, field) in fields {
                        if let Some(child) = properties.get(key)
                            && child.compatible(field) == Some(false)
                        {
                            return Some(false);
                        }
                    }
                }
                Some(true)
            }
        }
    }
}

fn validate_mapping(
    entry: &Value,
    path: &str,
    previous: &HashMap<&str, Rc<Schema>>,
    input_schema: &Rc<Schema>,
    request_context_schema: Option<&Value>,
    issues: &mut Vec<Issue>,
) -> Rc<Schema> {
    let Some(config) = entry["mapConfig"]
        .as_str()
        .and_then(|raw| serde_json::from_str::<Map<String, Value>>(raw).ok())
    else {
        issues.push(issue(
            "invalid-map-config",
            &format!("{path}.mapConfig"),
            "Mapping configuration must encode a JSON object.",
        ));
        return Schema::json(json!({}));
    };
    let mut properties = HashMap::with_capacity(config.len());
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
            properties.insert(key, Schema::json(schema_for_value(value)));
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
            properties.insert(key, Schema::json(json!({"type":"string"})));
            continue;
        }
        if let Some(request_path) = descriptor.get("requestContextPath").and_then(Value::as_str) {
            if !canonical_path(request_path) || request_path.is_empty() {
                issues.push(issue(
                    "invalid-map-config",
                    &format!("{descriptor_path}.requestContextPath"),
                    "Mapping paths must use plain dotted segments.",
                ));
            } else {
                let schema = request_context_schema
                    .and_then(|schema| schema_at_path(schema, request_path))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                properties.insert(key, Schema::json(schema));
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
                let mut schemas = step_ids.iter().filter_map(|id| previous.get(*id));
                schemas
                    .next()
                    .filter(|first| schemas.all(|schema| schema == *first))
            };
            let selected = source_schema.and_then(|schema| schema.at_path(path_value));
            if source_schema.is_some() && selected.is_none() {
                issues.push(issue(
                    "invalid-map-config",
                    &format!("{descriptor_path}.path"),
                    &format!("Path \"{path_value}\" does not exist in the source schema."),
                ));
            }
            properties.insert(key, selected.unwrap_or_else(|| Schema::json(json!({}))));
        }
    }
    Rc::new(Schema::Object(properties))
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
            if let Some((first, rest)) = values.split_first() {
                let item_schema = schema_for_value(first);
                if rest
                    .iter()
                    .all(|value| schema_for_value(value) == item_schema)
                {
                    schema["items"] = item_schema;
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

pub(super) fn infer_graph_schemas(member: &Definition<'_>, issues: &mut Vec<Issue>) {
    let input = Schema::json(member.input.clone());
    let mut current = Rc::clone(&input);
    let mut step_outputs = HashMap::new();
    for (index, entry) in member.graph.iter().enumerate() {
        match entry["type"].as_str() {
            Some("mapping") => {
                current = validate_mapping(
                    entry,
                    &format!("graph.{index}"),
                    &step_outputs,
                    &input,
                    member.request_context,
                    issues,
                );
            }
            Some("parallel") => {
                let Some(children) = entry["steps"].as_array() else {
                    issues.push(issue(
                        "invalid-graph",
                        &format!("graph.{index}.steps"),
                        "Parallel steps must be an array.",
                    ));
                    continue;
                };
                let mut properties = HashMap::with_capacity(children.len());
                for (position, child) in children.iter().enumerate() {
                    let Some(id) = child["id"].as_str() else {
                        issues.push(issue(
                            "invalid-graph",
                            &format!("graph.{index}.steps.{position}.id"),
                            "Timer id must be a string.",
                        ));
                        continue;
                    };
                    step_outputs.insert(id, Rc::clone(&current));
                    properties.insert(id.to_owned(), Rc::clone(&current));
                }
                current = Rc::new(Schema::Object(properties));
            }
            Some("sleep" | "sleepUntil") => {}
            _ => {
                issues.push(issue(
                    "invalid-graph",
                    &format!("graph.{index}.type"),
                    "Unknown graph entry.",
                ));
                continue;
            }
        }
        if let Some(id) = entry.get("id").and_then(Value::as_str) {
            step_outputs.insert(id, Rc::clone(&current));
        }
    }
    if current.compatible(member.output) == Some(false) {
        issues.push(issue(
            "incompatible-schema",
            "outputSchema",
            "Workflow output schema is incompatible with the final step output.",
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

    #[test]
    fn sleep_output_is_available_to_a_downstream_mapping() {
        let definition = json!({"id":"workflow","inputSchema":{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]},"outputSchema":{"type":"object","properties":{"result":{"type":"string"}},"required":["result"]},"graph":[{"type":"sleep","id":"pause","duration":1},{"type":"mapping","id":"mapped","mapConfig":"{\"result\":{\"path\":\"value\",\"step\":\"pause\"}}"}]});
        assert_eq!(prepare(&definition), Ok(vec![0]));
    }

    #[test]
    fn parallel_timers_expose_container_and_child_outputs_to_mapping() {
        let mut definition = json!({
            "id":"workflow",
            "inputSchema":{"type":"object","properties":{"text":{"type":"string"}}},
            "outputSchema":{"type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}},"required":["a","b"]},
            "graph":[
                {"type":"parallel","id":"branches","steps":[{"type":"sleep","id":"wait","duration":1}]},
                {"type":"mapping","id":"mapped","mapConfig":json!({
                    "a":{"path":"wait.text","step":"branches"},
                    "b":{"path":"text","step":"wait"}
                }).to_string()}
            ]
        });
        assert_eq!(prepare(&definition), Ok(vec![0]));
        definition["outputSchema"]["properties"]["a"]["type"] = json!("integer");
        assert!(
            prepare(&definition)
                .unwrap_err()
                .contains("[incompatible-schema] outputSchema")
        );
    }

    #[test]
    fn parallel_rejects_non_timer_children() {
        let definition = json!({"id":"workflow","inputSchema":{"type":"string"},"outputSchema":{"type":"object","properties":{},"required":[]},"graph":[{"type":"parallel","steps":[{"type":"agent","id":"worker_result","agentId":"worker","outputSchema":{"type":"string"}}]}]});
        let error = prepare(&definition).unwrap_err();
        assert!(error.contains("graph.0.steps.0 must be a sleep or sleepUntil leaf"));
    }

    #[test]
    fn conditional_entries_are_not_admitted() {
        let definition = json!({"id":"workflow","inputSchema":{},"outputSchema":{},"graph":[{"type":"conditional","steps":[{"type":"agent","id":"worker_result","agentId":"worker"}],"predicates":[{"op":"truthy","value":{"path":"inputData"}}]}]});
        assert!(
            prepare(&definition)
                .unwrap_err()
                .contains("unsupported Scarlett entry type \"conditional\"")
        );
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
        assert_eq!(prepare(&definition), Ok(vec![0]));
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
        assert_eq!(prepare(&init_data), Ok(vec![0]));
        let definition = mapping_source_definition(json!(["pause", "pause2"]), None);
        assert_eq!(prepare(&definition), Ok(vec![0]));
    }

    #[test]
    fn mapping_rejects_empty_or_invalid_step_arrays() {
        for step in [json!([]), json!(["pause", ""]), json!(["pause", 7])] {
            let definition = mapping_source_definition(step, None);
            let error = prepare(&definition).unwrap_err();
            assert!(
                error.contains("[invalid-map-config] graph.2.mapConfig.out"),
                "{error}"
            );
        }
    }
}
