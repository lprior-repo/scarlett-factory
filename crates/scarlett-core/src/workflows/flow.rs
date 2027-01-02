use super::{Definition, Issue, issue};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(PartialEq, Eq)]
enum Schema {
    Json(Value),
    Object(HashMap<String, Rc<Schema>>),
    Array(Rc<Schema>),
    Alternatives(Vec<Rc<Schema>>),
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
            Self::Array(item) => {
                let (index, rest) = match path.split_once('.') {
                    Some(parts) => parts,
                    None => (path, ""),
                };
                if index == "length" && rest.is_empty() {
                    Some(Self::json(json!({"type":"integer"})))
                } else if index.parse::<usize>().is_ok() {
                    item.at_path(rest)
                } else {
                    None
                }
            }
            Self::Alternatives(alternatives) => alternatives.iter()
                .map(|schema| schema.at_path(path))
                .collect::<Option<Vec<_>>>()
                .map(|schemas| Rc::new(Self::Alternatives(schemas))),
            Self::Object(properties) => {
                let (field, rest) = match path.split_once('.') {
                    Some(parts) => parts,
                    None => (path, ""),
                };
                properties.get(field)?.at_path(rest)
            }
        }
    }

    fn compatible(&self, destination: &Value) -> Option<bool> {
        match self {
            Self::Json(schema) => schema_compatibility(schema, destination),
            Self::Array(item) => {
                if destination.get("type")?.as_str()? != "array" {
                    return Some(false);
                }
                item.compatible(destination.get("items")?)
            }
            Self::Alternatives(alternatives) => {
                let mut unknown = false;
                for schema in alternatives {
                    match schema.compatible(destination) {
                        Some(false) => return Some(false),
                        None => unknown = true,
                        Some(true) => {}
                    }
                }
                if unknown { None } else { Some(true) }
            }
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

struct MappingContext<'p, 'i> {
    path: &'p str,
    previous: &'p HashMap<&'p str, Rc<Schema>>,
    input_schema: &'p Rc<Schema>,
    request_context_schema: Option<&'p Value>,
    issues: &'i mut Vec<Issue>,
}

impl MappingContext<'_, '_> {
    fn report(&mut self, path: &str, message: &str) {
        self.issues.push(issue("invalid-map-config", path, message));
    }

    fn report_reference(&mut self, path: &str, message: &str) {
        self.issues
            .push(issue("invalid-map-reference", path, message));
    }
}

fn parse_map_config(
    entry: &Value,
    path: &str,
    issues: &mut Vec<Issue>,
) -> Option<Map<String, Value>> {
    let parsed = match entry.get("mapConfig").and_then(Value::as_str) {
        Some(raw) => match serde_json::from_str::<Map<String, Value>>(raw) {
            Ok(config) => Some(config),
            Err(_) => None,
        },
        None => None,
    };
    if parsed.is_none() {
        issues.push(issue(
            "invalid-map-config",
            &format!("{path}.mapConfig"),
            "Mapping configuration must encode a JSON object.",
        ));
    }
    parsed
}

fn mapping_forms(descriptor: &Map<String, Value>) -> usize {
    usize::from(descriptor.contains_key("value"))
        + usize::from(descriptor.get("template").is_some_and(Value::is_string))
        + usize::from(
            descriptor
                .get("requestContextPath")
                .is_some_and(Value::is_string),
        )
        + usize::from(descriptor.contains_key("path"))
}

fn validate_template_descriptor(
    template: &str,
    descriptor_path: &str,
    context: &mut MappingContext<'_, '_>,
) {
    let syntax_error =
        match crate::contracts::workflow_mapping_template::validate_template(template) {
            Ok(()) => None,
            Err(error) => Some(error),
        };
    if let Some(error) = syntax_error {
        context.report_reference(&format!("{descriptor_path}.template"), &error.to_string());
    } else if template.contains("{{") {
        context.report_reference(
            &format!("{descriptor_path}.template"),
            "Templates use ${...} placeholders, not {{...}}.",
        );
    } else {
        for referenced in
            crate::contracts::workflow_mapping_template::collect_template_step_ids(template)
        {
            if !context.previous.contains_key(referenced) {
                context.report_reference(
                    &format!("{descriptor_path}.template"),
                    "Template references must use an available workflow-local source.",
                );
            }
        }
    }
}

fn step_ids(descriptor: &Map<String, Value>) -> Vec<&str> {
    let value = match descriptor.get("step") {
        Some(value) => value,
        None => return Vec::new(),
    };
    if let Some(step) = value.as_str() {
        return vec![step];
    }
    match value.as_array() {
        Some(steps) => steps.iter().filter_map(Value::as_str).collect(),
        None => Vec::new(),
    }
}

fn invalid_step_value(value: &Value) -> bool {
    value.as_str().is_some_and(str::is_empty)
        || value.as_array().is_some_and(|steps| {
            steps.is_empty()
                || steps
                    .iter()
                    .any(|step| step.as_str().is_none_or(str::is_empty))
        })
        || (!value.is_string() && !value.is_array())
}

fn invalid_path_fields(descriptor: &Map<String, Value>) -> bool {
    if descriptor.get("step").is_some_and(invalid_step_value) {
        return true;
    }
    if descriptor
        .get("initData")
        .is_some_and(|value| !value.is_boolean())
    {
        return true;
    }
    descriptor.get("step").is_some_and(|value| {
        value.is_array()
            && value
                .as_array()
                .is_some_and(|steps| steps.iter().any(|step| !step.is_string()))
    })
}

fn path_source_schema<'p>(
    previous: &'p HashMap<&'p str, Rc<Schema>>,
    input_schema: &'p Rc<Schema>,
    descriptor_path: &str,
    has_init: bool,
    step_ids: &[&str],
    issues: &mut Vec<Issue>,
) -> Result<Option<&'p Rc<Schema>>, ()> {
    if has_init {
        return Ok(Some(input_schema));
    }
    let missing = step_ids.iter().find(|id| !previous.contains_key(**id));
    if let Some(missing) = missing {
        issues.push(issue(
            "invalid-map-reference",
            &format!("{descriptor_path}.step"),
            &format!("Mapping source \"{missing}\" must be a preceding workflow-local step."),
        ));
        return Err(());
    }
    let mut schemas = step_ids.iter().filter_map(|id| previous.get(*id));
    Ok(schemas
        .next()
        .filter(|first| schemas.all(|schema| schema == *first)))
}

fn validate_path_descriptor(
    key: String,
    descriptor: &Map<String, Value>,
    descriptor_path: &str,
    context: &mut MappingContext<'_, '_>,
    properties: &mut HashMap<String, Rc<Schema>>,
) {
    let path_value = match descriptor.get("path").and_then(Value::as_str) {
        Some(path) => path,
        None => {
            context.report(
                &format!("{descriptor_path}.path"),
                "Mapping paths must use plain dotted segments.",
            );
            return;
        }
    };
    let has_init = descriptor.get("initData").and_then(Value::as_bool) == Some(true);
    let step_ids = step_ids(descriptor);
    if invalid_path_fields(descriptor) {
        context.report(
            descriptor_path,
            "Path mapping step/initData fields have invalid types.",
        );
        return;
    }
    if !path_value.is_empty() && !canonical_path(path_value) {
        context.report(
            &format!("{descriptor_path}.path"),
            "Mapping paths must use plain dotted segments.",
        );
        return;
    }
    if has_init == !step_ids.is_empty() {
        context.report(
            descriptor_path,
            "Path mappings must reference exactly one of initData or step.",
        );
        return;
    }
    let source_schema = match path_source_schema(
        context.previous,
        context.input_schema,
        descriptor_path,
        has_init,
        &step_ids,
        context.issues,
    ) {
        Ok(schema) => schema,
        Err(()) => return,
    };
    let selected = source_schema.and_then(|schema| schema.at_path(path_value));
    if source_schema.is_some() && selected.is_none() {
        context.report(
            &format!("{descriptor_path}.path"),
            &format!("Path \"{path_value}\" does not exist in the source schema."),
        );
    }
    let schema = match selected {
        Some(schema) => schema,
        None => Schema::json(json!({})),
    };
    properties.insert(key, schema);
}

fn validate_descriptor(
    key: String,
    descriptor: &Value,
    context: &mut MappingContext<'_, '_>,
    properties: &mut HashMap<String, Rc<Schema>>,
) {
    let descriptor_path = format!("{}.mapConfig.{key}", context.path);
    let descriptor = match descriptor.as_object() {
        Some(descriptor) => descriptor,
        None => {
            context.report(&descriptor_path, "Mapping descriptor must be an object.");
            return;
        }
    };
    if mapping_forms(descriptor) != 1 {
        context.report(
            &descriptor_path,
            "Mapping descriptor must define exactly one source.",
        );
        return;
    }
    if let Some(value) = descriptor.get("value") {
        properties.insert(key, Schema::json(schema_for_value(value)));
        return;
    }
    if let Some(template) = descriptor.get("template").and_then(Value::as_str) {
        validate_template_descriptor(template, &descriptor_path, context);
        properties.insert(key, Schema::json(json!({"type":"string"})));
        return;
    }
    if let Some(request_path) = descriptor.get("requestContextPath").and_then(Value::as_str) {
        if !canonical_path(request_path) || request_path.is_empty() {
            context.report(
                &format!("{descriptor_path}.requestContextPath"),
                "Mapping paths must use plain dotted segments.",
            );
            return;
        }
        let schema = match context
            .request_context_schema
            .and_then(|schema| schema_at_path(schema, request_path))
        {
            Some(schema) => schema.clone(),
            None => json!({}),
        };
        properties.insert(key, Schema::json(schema));
        return;
    }
    if descriptor.contains_key("path") {
        validate_path_descriptor(key, descriptor, &descriptor_path, context, properties);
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
    let Some(config) = parse_map_config(entry, path, issues) else {
        return Schema::json(json!({}));
    };
    let mut context = MappingContext {
        path,
        previous,
        input_schema,
        request_context_schema,
        issues,
    };
    let mut properties = HashMap::with_capacity(config.len());
    for (key, descriptor) in &config {
        validate_descriptor(key.clone(), descriptor, &mut context, &mut properties);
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
                    && let Some(object) = schema.as_object_mut()
                {
                    object.insert("items".to_owned(), item_schema);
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
        if matches!(current.get("type"), Some(Value::String(kind)) if kind == "array") {
            static LENGTH: std::sync::LazyLock<Value> =
                std::sync::LazyLock::new(|| json!({"type":"integer","minimum":0}));
            if segment == "length" {
                return Some(&*LENGTH);
            }
            match segment.parse::<usize>() {
                Ok(_) => {}
                Err(_) => return None,
            }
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

struct Inference<'a> {
    input: Rc<Schema>,
    context: Option<&'a Value>,
    outputs: HashMap<&'a str, Rc<Schema>>,
    checking_feedback: bool,
}

impl<'a> Inference<'a> {
    fn infer(&mut self, entry: &'a Value, path: &str, current: Rc<Schema>, issues: &mut Vec<Issue>) -> Rc<Schema> {
        if let Some(schema) = entry.get("inputSchema") {
            super::entries::validate_schema(schema, &format!("{path}.inputSchema"), issues);
            if current.compatible(schema) == Some(false) {
                issues.push(issue("incompatible-schema", &format!("{path}.inputSchema"), "Step input schema is incompatible with the preceding output."));
            }
        }
        let schema = match entry["type"].as_str() {
            Some("mapping") => validate_mapping(entry, path, &self.outputs, &self.input, self.context, issues),
            Some("sleep" | "sleepUntil") => current,
            Some("sequence" | "parallel" | "conditional" | "branch") => {
                let mut last = Rc::clone(&current);
                let mut properties = HashMap::new();
                let mut alternatives = vec![Rc::clone(&current)];
                let previous = self.outputs.clone();
                let mut child_outputs = HashMap::new();
                for (position, child) in entry["steps"].as_array().into_iter().flatten().enumerate() {
                    if entry["type"] != "sequence" {
                        self.outputs.clone_from(&previous);
                        last = Rc::clone(&current);
                    }
                    last = self.infer(child, &format!("{path}.steps.{position}"), last, issues);
                    child_outputs.extend(self.outputs.iter().filter(|(id, _)| !previous.contains_key(*id)).map(|(&id, schema)| (id, Rc::clone(schema))));
                    alternatives.push(Rc::clone(&last));
                    if let Some(id) = child["id"].as_str() {
                        properties.insert(id, Rc::clone(&last));
                    }
                }
                match entry["type"].as_str() {
                    Some("parallel") => {
                        self.outputs = previous;
                        self.outputs.extend(properties.iter().map(|(&id, schema)| (id, Rc::clone(schema))));
                        Rc::new(Schema::Object(properties.into_iter().map(|(id, schema)| (id.to_owned(), schema)).collect()))
                    }
                    Some("sequence") => last,
                    _ => {
                        self.outputs = previous;
                        self.outputs.extend(child_outputs);
                        Rc::new(Schema::Alternatives(alternatives))
                    }
                }
            }
            Some("foreach") => {
                let item = current.at_path("0").unwrap_or_else(|| Schema::json(json!({})));
                let child = self.infer(&entry["step"], &format!("{path}.step"), item, issues);
                Rc::new(Schema::Array(child))
            }
            Some("loop") => {
                let previous = self.outputs.clone();
                let result = self.infer(&entry["step"], &format!("{path}.step"), current, issues);
                if !self.checking_feedback && entry.get("maxIterations").and_then(Value::as_u64) != Some(1) {
                    let first_outputs = self.outputs.clone();
                    self.outputs = previous;
                    self.checking_feedback = true;
                    self.infer(&entry["step"], &format!("{path}.step"), Rc::clone(&result), issues);
                    self.checking_feedback = false;
                    self.outputs = first_outputs;
                }
                result
            },
            _ => {
                let field = if entry["type"] == "suspend" { "resumeSchema" } else { "outputSchema" };
                if let Some(schema) = entry.get(field) {
                    super::entries::validate_schema(schema, &format!("{path}.{field}"), issues);
                    Schema::json(schema.clone())
                } else if entry["type"] == "agent" {
                    Schema::json(json!({"type":"object","properties":{"text":{"type":"string"}}}))
                } else {
                    Schema::json(json!({}))
                }
            }
        };
        if let Some(id) = entry["id"].as_str() {
            self.outputs.insert(id, Rc::clone(&schema));
        }
        schema
    }
}

pub(super) fn infer_graph_schemas(member: &Definition<'_>, issues: &mut Vec<Issue>) {
    let mut current = Schema::json(member.input.clone());
    let mut inference = Inference {
        input: Rc::clone(&current),
        context: member.request_context,
        outputs: HashMap::new(),
        checking_feedback: false,
    };
    for (index, entry) in member.graph.iter().enumerate() {
        current = inference.infer(entry, &format!("graph.{index}"), current, issues);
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
    let numeric = matches!((source_type, destination_type), ("integer", "number"));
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
    fn parallel_infers_agent_output_schema() {
        let definition = json!({"id":"workflow","inputSchema":{"type":"string"},"outputSchema":{"type":"object","properties":{},"required":[]},"graph":[{"type":"parallel","steps":[{"type":"agent","id":"worker_result","agentId":"worker","outputSchema":{"type":"string"}}]}]});
        assert_eq!(prepare(&definition), Ok(vec![0]));
        let mut invalid = definition;
        invalid["outputSchema"]["properties"]["worker_result"] = json!({"type":"integer"});
        assert!(prepare(&invalid).unwrap_err().contains("incompatible-schema"));
    }

    #[test]
    fn nested_numeric_output_requires_compatible_workflow_schema() {
        let mut definition = json!({
            "id":"workflow",
            "inputSchema":{},
            "outputSchema":{"type":"array","items":{"type":"integer"}},
            "graph":[{"type":"foreach","step":{"type":"tool","id":"measure","toolId":"measure","outputSchema":{"type":"number"}}}]
        });
        assert!(prepare(&definition).unwrap_err().contains("incompatible-schema"));
        definition["graph"][0]["step"]["outputSchema"]["type"] = json!("integer");
        assert_eq!(prepare(&definition), Ok(vec![0]));
        definition["outputSchema"]["items"]["type"] = json!("number");
        assert_eq!(prepare(&definition), Ok(vec![0]));
    }

    #[test]
    fn foreach_mapping_preserves_item_output_schema() {
        let mut definition = json!({
            "id":"workflow",
            "inputSchema":{"type":"array","items":{"type":"object"}},
            "outputSchema":{"type":"array","items":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}},
            "graph":[{"type":"foreach","step":{"type":"mapping","id":"mapped","mapConfig":"{\"name\":{\"value\":\"Alice\"}}"}}]
        });
        assert_eq!(prepare(&definition), Ok(vec![0]));
        definition["outputSchema"]["items"]["properties"]["name"]["type"] = json!("integer");
        assert!(prepare(&definition).unwrap_err().contains("incompatible-schema"));
    }

    #[test]
    fn foreach_preserves_conditional_item_alternatives() {
        let mut definition = json!({
            "id":"workflow",
            "inputSchema":{"type":"array","items":{"type":"string"}},
            "outputSchema":{"type":"array","items":{"type":"string"}},
            "graph":[{"type":"foreach","step":{"type":"conditional","steps":[{"type":"tool","id":"result","toolId":"tool","outputSchema":{"type":"integer"}}],"predicates":[{"op":"truthy","value":{"path":"inputData"}}]}}]
        });
        assert!(prepare(&definition).unwrap_err().contains("incompatible-schema"));
        definition["graph"][0]["step"]["steps"][0]["outputSchema"]["type"] = json!("string");
        assert_eq!(prepare(&definition), Ok(vec![0]));
    }

    #[test]
    fn conditional_output_checks_selected_and_unmatched_paths() {
        for kind in ["conditional", "branch"] {
            let mut definition = json!({
                "id":"workflow", "inputSchema":{"type":"string"},
                "outputSchema":{"type":"string"},
                "graph":[{"type":kind,"steps":[{"type":"tool","id":"result","toolId":"tool","outputSchema":{"type":"integer"}}],"predicates":[{"op":"truthy","value":{"path":"inputData"}}]}]
            });
            assert!(prepare(&definition).unwrap_err().contains("incompatible-schema"));
            definition["graph"][0]["steps"][0]["outputSchema"]["type"] = json!("string");
            assert_eq!(prepare(&definition), Ok(vec![0]));
            definition["inputSchema"]["type"] = json!("integer");
            assert!(prepare(&definition).unwrap_err().contains("incompatible-schema"));
        }
    }

    #[test]
    fn downstream_mapping_can_reference_nested_executed_steps() {
        for kind in ["conditional", "branch", "foreach"] {
            let child = json!({"type":"tool","id":"child","toolId":"tool","outputSchema":{"type":"object","properties":{"value":{"type":"string"}}}});
            let container = if kind == "foreach" {
                json!({"type":kind,"step":child})
            } else {
                json!({"type":kind,"steps":[child],"predicates":[{"op":"truthy","value":{"path":"inputData"}}]})
            };
            let mut definition = json!({"id":"workflow","inputSchema":{},"outputSchema":{"type":"object","properties":{"value":{"type":"string"}}},"graph":[container,{"type":"mapping","id":"mapped","mapConfig":"{\"value\":{\"step\":\"child\",\"path\":\"value\"}}"}]});
            assert_eq!(prepare(&definition), Ok(vec![0]), "{kind}");
            definition["outputSchema"]["properties"]["value"]["type"] = json!("integer");
            assert!(prepare(&definition).unwrap_err().contains("incompatible-schema"), "{kind}");
        }
    }

    #[test]
    fn conditional_entries_require_matching_predicates() {
        let definition = json!({"id":"workflow","inputSchema":{},"outputSchema":{},"graph":[{"type":"conditional","steps":[{"type":"agent","id":"worker_result","agentId":"worker"}],"predicates":[{"op":"truthy","value":{"path":"inputData"}}]}]});
        assert_eq!(prepare(&definition), Ok(vec![0]));
        let mut invalid = definition;
        invalid["graph"][0]["predicates"] = json!([]);
        assert!(prepare(&invalid).unwrap_err().contains("one predicate per branch"));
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
