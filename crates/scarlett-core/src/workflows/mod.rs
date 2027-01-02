use std::collections::HashSet;

use serde_json::{Map, Value};

pub mod engine;
mod entries;
mod flow;
pub mod mapping;

#[derive(Clone, Copy)]
pub struct Evaluation<'a> {
    pub init_data: &'a Value,
    pub state: &'a Value,
    pub request_context: &'a Value,
    pub step_results: &'a std::collections::BTreeMap<String, Value>,
}

struct Definition<'a> {
    state: Option<&'a Value>,
    request_context: Option<&'a Value>,
    id: &'a str,
    input: &'a Value,
    output: &'a Value,
    graph: &'a [Value],
}

struct Issue {
    code: String,
    path: String,
    message: String,
}

pub fn prepare(config: &Value) -> Result<Vec<usize>, String> {
    let root = parse_definition(config, "")?;
    let dependencies = match config.get("dependencies") {
        None => &[],
        Some(Value::Array(values)) => values.as_slice(),
        Some(_) => return Err("Dynamic workflow dependencies must be an array.".to_owned()),
    };
    let mut ids = HashSet::with_capacity(dependencies.len() + 1);
    ids.insert(root.id);
    let mut issues = Vec::new();
    for dependency in dependencies {
        let member = parse_definition(dependency, "dependencies")?;
        if !ids.insert(member.id) {
            return Err(format!(
                "Dynamic workflow bundle contains more than one definition with id \"{}\". Ids must be unique within a bundle.",
                member.id
            ));
        }
        validate_member(&member, &mut issues);
    }
    validate_member(&root, &mut issues);
    if !issues.is_empty() {
        let details = issues
            .iter()
            .map(|issue| format!("- [{}] {}: {}", issue.code, issue.path, issue.message))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "Dynamic workflow bundle failed validation with {} issue(s):\n{details}",
            issues.len()
        ));
    }
    Ok((0..=dependencies.len()).collect())
}

fn parse_definition<'a>(value: &'a Value, prefix: &str) -> Result<Definition<'a>, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("{prefix} must be a workflow definition object."));
    };
    reject_unknown_keys(object, prefix)?;
    let id = definition_id(object, prefix)?;
    validate_schema_fields(object, prefix)?;
    let Some(graph) = object.get("graph").and_then(Value::as_array) else {
        return Err(format!("{prefix} graph must be an array."));
    };
    engine::admit(value).map_err(|message| {
        if prefix.is_empty() {
            message
        } else {
            format!("{prefix} {message}")
        }
    })?;
    Ok(Definition {
        state: object.get("stateSchema"),
        request_context: object.get("requestContextSchema"),
        id,
        input: match object.get("inputSchema") {
            Some(value) => value,
            None => &Value::Null,
        },
        output: match object.get("outputSchema") {
            Some(value) => value,
            None => &Value::Null,
        },
        graph,
    })
}

const DEFINITION_KEYS: &[&str] = &[
    "id",
    "description",
    "metadata",
    "authorId",
    "inputSchema",
    "outputSchema",
    "stateSchema",
    "requestContextSchema",
    "graph",
    "schedule",
];

fn reject_unknown_keys(object: &Map<String, Value>, prefix: &str) -> Result<(), String> {
    let unknown = object.keys().find(|key| {
        !(prefix.is_empty() && key.as_str() == "dependencies")
            && !DEFINITION_KEYS.contains(&key.as_str())
    });
    match unknown {
        Some(key) => Err(format!("{prefix} contains unrecognized key {key}.")),
        None => Ok(()),
    }
}

fn definition_id<'a>(object: &'a Map<String, Value>, prefix: &str) -> Result<&'a str, String> {
    match object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        Some(id) => Ok(id),
        None => Err(format!("{prefix} workflow id must be a non-empty string.")),
    }
}

fn valid_optional_field(field: &str, value: &Value) -> bool {
    if value.is_object() {
        return true;
    }
    field == "schedule"
        && value
            .as_array()
            .is_some_and(|schedules| schedules.iter().all(Value::is_object))
}

fn validate_schema_fields(object: &Map<String, Value>, prefix: &str) -> Result<(), String> {
    for field in ["inputSchema", "outputSchema"] {
        if !object.get(field).is_some_and(Value::is_object) {
            return Err(format!("{prefix} {field} must be a JSON Schema object."));
        }
    }
    for field in [
        "stateSchema",
        "requestContextSchema",
        "metadata",
        "schedule",
    ] {
        if object
            .get(field)
            .is_some_and(|value| !valid_optional_field(field, value))
        {
            return Err(format!("{prefix} {field} must be an object."));
        }
    }
    if object
        .get("description")
        .is_some_and(|value| !value.is_string())
    {
        return Err(format!("{prefix} description must be a string."));
    }
    Ok(())
}

fn validate_member(member: &Definition<'_>, issues: &mut Vec<Issue>) {
    for (field, schema) in [
        ("inputSchema", Some(member.input)),
        ("outputSchema", Some(member.output)),
        ("stateSchema", member.state),
        ("requestContextSchema", member.request_context),
    ] {
        if let Some(schema) = schema {
            entries::validate_schema(schema, field, issues);
        }
    }
    flow::infer_graph_schemas(member, issues);
}

fn issue(code: &str, path: &str, message: &str) -> Issue {
    Issue {
        code: code.to_owned(),
        path: path.to_owned(),
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::prepare;
    use serde_json::{Value, json};

    fn definition(id: &str, graph: Value) -> Value {
        json!({"id":id,"inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"graph":graph})
    }

    #[test]
    fn marked_and_unmarked_parallel_timers_finish_cleanly() {
        let mut config = definition(
            "sample",
            json!([{"type":"parallel","id":"waits","steps":[
                {"type":"sleep","id":"short","duration":1.0},
                {"type":"sleepUntil","id":"later","date":"2030-01-01T00:00:00.000Z"}
            ]}]),
        );
        assert_eq!(prepare(&config), Ok(vec![0]));
        config["metadata"] = json!({"scarlettEngine":"scarlett-v1"});
        assert_eq!(prepare(&config), Ok(vec![0]));
    }

    #[test]
    fn stored_effects_are_admitted_with_or_without_a_marker() {
        for entry in [
            json!({"type":"agent","id":"worker","agentId":"worker"}),
            json!({"type":"tool","id":"run","toolId":"read"}),
            json!({"type":"workflow","id":"nested","workflowId":"child"}),
        ] {
            let mut config = definition("sample", json!([entry]));
            assert_eq!(prepare(&config), Ok(vec![0]));
            config["metadata"] = json!({"scarlettEngine":"scarlett-v1"});
            assert_eq!(prepare(&config), Ok(vec![0]));
        }
    }

    #[test]
    fn malformed_controls_are_rejected_with_or_without_a_marker() {
        for entry in [
            json!({"type":"classifier","id":"classify","classifierId":"score"}),
            json!({"type":"loop","loopType":"dowhile","step":{"type":"agent","id":"a","agentId":"worker"}}),
            json!({"type":"foreach","opts":{"concurrency":u64::MAX},"step":{"type":"agent","id":"a","agentId":"worker"}}),
        ] {
            let mut config = definition("sample", json!([entry]));
            let error = prepare(&config).unwrap_err();
            assert!(error.contains("graph.0"));
            config["metadata"] = json!({"scarlettEngine":"scarlett-v1"});
            assert_eq!(prepare(&config), Err(error));
        }
    }

    #[test]
    fn dependencies_require_the_same_native_graph_and_marker_as_the_root() {
        let graph = json!([{"type":"sleep","id":"pause","duration":0}]);
        let mut config = definition("root", graph.clone());
        config["dependencies"] = json!([definition("child", graph)]);
        assert_eq!(prepare(&config), Ok(vec![0, 1]));
        for marker in [json!(null), json!([]), json!("future-v2")] {
            config["dependencies"][0]["metadata"] = json!({"scarlettEngine":marker});
            assert!(prepare(&config).unwrap_err().contains("dependencies"));
        }
        for metadata in [json!({}), json!({"scarlettEngine":"scarlett-v1"})] {
            config["dependencies"][0]["metadata"] = metadata;
            config["dependencies"][0]["graph"] =
                json!([{"type":"tool","id":"child-tool","toolId":"read"}]);
            assert_eq!(prepare(&config), Ok(vec![0, 1]));
            config["dependencies"][0]["graph"][0]["toolId"] = json!("");
            let error = prepare(&config).unwrap_err();
            assert!(error.contains("dependencies") && error.contains("toolId"));
        }
    }

    #[test]
    fn bundle_preserves_dependency_order_and_rejects_duplicate_ids() {
        let graph = json!([{"type":"sleep","id":"pause","duration":0}]);
        let mut config = definition("root", graph.clone());
        config["dependencies"] = json!([definition("z", graph.clone()), definition("a", graph)]);
        assert_eq!(prepare(&config), Ok(vec![0, 1, 2]));
        for duplicate in ["root", "z"] {
            config["dependencies"][1]["id"] = json!(duplicate);
            assert!(prepare(&config).unwrap_err().contains("Ids must be unique"));
        }
    }

    #[test]
    fn schemas_are_checked_for_every_definition() {
        let graph = json!([{"type":"sleep","id":"pause","duration":0}]);
        let mut config = definition("root", graph.clone());
        config["dependencies"] = json!([definition("child", graph)]);
        config["inputSchema"] = json!({"type":"unsupported"});
        config["dependencies"][0]["outputSchema"] = json!({"oneOf":[]});
        let error = prepare(&config).unwrap_err();
        assert!(error.contains("[unsupported-schema-keyword] inputSchema"));
        assert!(error.contains("[unsupported-schema-keyword] outputSchema"));
    }
}
