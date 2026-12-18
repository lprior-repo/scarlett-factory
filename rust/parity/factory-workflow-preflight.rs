use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use sqlx::PgPool;
#[path = "factory-workflow-preflight-entries.rs"]
mod entries;
#[path = "factory-workflow-preflight-flow.rs"]
mod flow;
use entries::{validate_entry, validate_schema};
use flow::infer_graph_schemas;

use mastra_contracts::workflow_dynamic_graph::for_each_single_step_entry_with_path;

#[derive(Clone)]
struct Definition<'a> {
    state: Option<&'a Value>,
    request_context: Option<&'a Value>,
    id: &'a str,
    input: &'a Value,
    output: &'a Value,
    graph: &'a [Value],
}

#[derive(Clone)]
struct Issue {
    code: String,
    path: String,
    message: String,
}

struct Catalog {
    agents: HashSet<String>,
    tools: HashMap<String, (Option<Value>, Option<Value>)>,
    classifiers: HashSet<String>,
    classifier_schemas: HashMap<String, Option<Value>>,
    workflows: HashMap<String, (Value, Value)>,
}

pub(super) async fn validate(pool: &PgPool, config: &Value) -> Result<(), String> {
    let root = parse_definition(config, "")?;
    let dependencies = match config.get("dependencies") {
        None => &[][..],
        Some(Value::Array(values)) => values.as_slice(),
        Some(_) => return Err("Dynamic workflow dependencies must be an array.".to_owned()),
    };
    let mut members = Vec::with_capacity(dependencies.len().saturating_add(1));
    let mut ids = HashSet::with_capacity(dependencies.len().saturating_add(1));
    for dependency in dependencies {
        let member = parse_definition(dependency, "dependencies")?;
        if !ids.insert(member.id) {
            return Err(format!(
                "Dynamic workflow bundle contains more than one definition with id \"{}\". Ids must be unique within a bundle.",
                member.id
            ));
        }
        members.push(member);
    }
    if !ids.insert(root.id) {
        return Err(format!(
            "Dynamic workflow bundle contains more than one definition with id \"{}\". Ids must be unique within a bundle.",
            root.id
        ));
    }
    members.push(root);

    let mut catalog = registry_catalog();
    let mut refs = HashSet::new();
    let mut agents = HashSet::new();
    for member in &members {
        for_each_single_step_entry_with_path(member.graph, |entry, _| {
            if entry["type"] == "workflow"
                && let Some(id) = entry["workflowId"].as_str()
                && !ids.contains(id)
            {
                refs.insert(id);
            }
            if entry["type"] == "agent"
                && let Some(id) = entry["agentId"].as_str()
                && !catalog.agents.contains(id)
                && id != "workflow-builder"
            {
                agents.insert(id);
            }
        });
    }
    let load_error = |error: sqlx::Error| {
        tracing::error!(%error,"workflow references unavailable");
        "Unable to load workflow references".to_owned()
    };
    if !refs.is_empty() {
        let registered = super::factory_mastra_api_workflows::workflow_map()
            .map_err(|_| "Unable to load workflow registry")?;
        refs.retain(|id| {
            if let Some(workflow) = registered.get(*id) {
                catalog.workflows.insert(
                    (*id).to_owned(),
                    (
                        workflow["inputSchema"].clone(),
                        workflow["outputSchema"].clone(),
                    ),
                );
                false
            } else {
                true
            }
        });
        if !refs.is_empty() {
            let rows=sqlx::query_as::<_,(String,Value,Value)>(r#"SELECT id,"inputSchema","outputSchema" FROM mastra_workflow_definitions WHERE status='active' AND id=ANY($1)"#).bind(refs.into_iter().collect::<Vec<_>>()).fetch_all(pool).await.map_err(load_error)?;
            for (id, input, output) in rows {
                catalog.workflows.insert(id, (input, output));
            }
        }
    }
    if !agents.is_empty() {
        let owned=sqlx::query_scalar::<_,String>(r#"SELECT id FROM mastra_agents WHERE status='published' AND "authorId"=$1 AND id=ANY($2)"#).bind(super::factory_request_auth::LOCAL_USER_ID).bind(agents.into_iter().collect::<Vec<_>>()).fetch_all(pool).await.map_err(load_error)?;
        catalog.agents.extend(owned);
    }
    for member in &members {
        catalog.workflows.insert(
            member.id.to_owned(),
            (member.input.clone(), member.output.clone()),
        );
    }
    let mut issues = Vec::new();
    for member in &members {
        validate_member(member, &catalog, &mut issues);
    }

    validate_dependency_order(&members)?;
    if issues.is_empty() {
        Ok(())
    } else {
        let details = issues
            .iter()
            .map(|issue| format!("- [{}] {}: {}", issue.code, issue.path, issue.message))
            .collect::<Vec<_>>()
            .join("\n");
        Err(format!(
            "Dynamic workflow bundle failed validation with {} issue(s):\n{details}",
            issues.len()
        ))
    }
}

fn parse_definition<'a>(value: &'a Value, prefix: &str) -> Result<Definition<'a>, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("{prefix} must be a workflow definition object."));
    };
    if let Some(key) = object.keys().find(|key| {
        !(prefix.is_empty() && key.as_str() == "dependencies")
            && ![
                "id",
                "description",
                "metadata",
                "inputSchema",
                "outputSchema",
                "stateSchema",
                "requestContextSchema",
                "graph",
                "schedule",
            ]
            .contains(&key.as_str())
    }) {
        return Err(format!("{prefix} contains unrecognized key {key}."));
    }
    let Some(id) = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return Err(format!("{prefix} workflow id must be a non-empty string."));
    };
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
        if object.get(field).is_some_and(|value| {
            !value.is_object()
                && !(field == "schedule"
                    && value
                        .as_array()
                        .is_some_and(|schedules| schedules.iter().all(Value::is_object)))
        }) {
            return Err(format!("{prefix} {field} must be an object."));
        }
    }
    if object
        .get("description")
        .is_some_and(|value| !value.is_string())
    {
        return Err(format!("{prefix} description must be a string."));
    }
    let Some(graph) = object.get("graph").and_then(Value::as_array) else {
        return Err(format!("{prefix} graph must be an array."));
    };
    Ok(Definition {
        state: object.get("stateSchema"),
        request_context: object.get("requestContextSchema"),
        id,
        input: &object["inputSchema"],
        output: &object["outputSchema"],
        graph,
    })
}

fn registry_catalog() -> Catalog {
    let registry = super::factory_mastra_api_agents::registry();
    let agents = registry
        .get("agents")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|agents| {
            agents.iter().flat_map(|(key, agent)| {
                std::iter::once(key.clone())
                    .chain(agent.get("id").and_then(Value::as_str).map(str::to_owned))
            })
        })
        .filter(|id| id != "workflow-builder")
        .collect();
    let tools = registry
        .get("toolDetails")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|tools| {
            tools.iter().flat_map(|(id, tool)| {
                let schemas = (
                    schema_value(tool.get("inputSchema")),
                    schema_value(tool.get("outputSchema")),
                );
                std::iter::once((id.clone(), schemas.clone())).chain(
                    tool.get("id")
                        .and_then(Value::as_str)
                        .map(|alias| (alias.to_owned(), schemas)),
                )
            })
        })
        .collect();
    let classifier_definitions = classifier_schemas();
    let classifiers = classifier_definitions
        .keys()
        .cloned()
        .collect::<HashSet<_>>();
    let classifier_schemas = classifier_definitions
        .iter()
        .map(|(id, (_, output))| (id.clone(), output.clone()))
        .collect();
    Catalog {
        agents,
        tools,
        classifiers,
        classifier_schemas,
        workflows: HashMap::new(),
    }
}

fn classifier_schemas() -> HashMap<String, (Option<Value>, Option<Value>)> {
    let definitions = super::factory_mastra_api_agents::listing("list-available-classifiers")
        .and_then(|value| value.get("classifiers").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    definitions.iter().filter_map(|classifier| {
        let id = classifier.get("id")?.as_str()?.to_owned();
        let questions = classifier.get("questions").and_then(Value::as_object);
        let answer_properties = questions.map(|questions| {
            questions.iter().map(|(question_id, question)| {
                let kind = question.get("type").and_then(Value::as_str).unwrap_or("boolean");
                let schema = match kind {
                    "choice" => {
                        let choices = question.get("criteria").and_then(Value::as_array).map(|values| values.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>()).unwrap_or_default();
                        json!({"type":"object", "properties":{"type":{"type":"string","enum":["choice","refusal"]},"choice":{"type":"string","enum":choices},"probabilities":{"type":"object","properties":{},"additionalProperties":false}},"required":["type"]})
                    }
                    "score" => json!({"type":"object", "properties":{"type":{"type":"string","enum":["score","refusal"]},"score":{"type":"number"},"probabilities":{"type":"object"}},"required":["type"]}),
                    _ => json!({"type":"object", "properties":{"type":{"type":"string","enum":["boolean","refusal"]},"probability":{"type":"number"}},"required":["type"]}),
                };
                (question_id.clone(), schema)
            }).collect::<Map<_, _>>()
        }).unwrap_or_default();
        let output = json!({"type":"object", "properties":{"answers":{"type":"object", "properties":answer_properties,"required":answer_properties.keys().collect::<Vec<_>>()},"usage":{"type":"object"}},"required":["answers","usage"]});
        Some((id, (Some(json!({})), Some(output))))
    }).collect()
}

fn schema_value(value: Option<&Value>) -> Option<Value> {
    let value = value?;
    let value = if let Some(schema) = value.as_str() {
        serde_json::from_str::<Value>(schema).ok()?
    } else {
        value.clone()
    };
    let schema = value.get("json").unwrap_or(&value);
    schema
        .as_object()
        .map(|schema| Value::Object(schema.clone()))
}

fn validate_member(member: &Definition<'_>, catalog: &Catalog, issues: &mut Vec<Issue>) {
    issues.extend(
        mastra_contracts::workflow_structure::validate_workflow_structure(member.id, member.graph)
            .into_iter()
            .filter_map(issue_from_value),
    );
    for (field, schema) in [
        ("inputSchema", Some(member.input)),
        ("outputSchema", Some(member.output)),
        ("stateSchema", member.state),
        ("requestContextSchema", member.request_context),
    ] {
        if let Some(schema) = schema {
            validate_schema(schema, field, issues);
        }
    }
    for (index, entry) in member.graph.iter().enumerate() {
        let path = format!("graph.{index}");

        validate_entry(entry, &path, true, issues);
    }
    for_each_single_step_entry_with_path(member.graph, |entry, path| {
        for key in ["inputSchema", "outputSchema"] {
            if let Some(schema) = entry.get(key) {
                validate_schema(schema, &format!("{path}.{key}"), issues);
            }
        }
    });
    infer_graph_schemas(member, catalog, issues);
    for_each_single_step_entry_with_path(member.graph, |entry, path| {
        validate_references(entry, path, catalog, member.id, issues);
    });
}

fn validate_references(
    entry: &Value,
    path: &str,
    catalog: &Catalog,
    current_id: &str,
    issues: &mut Vec<Issue>,
) {
    let Some(kind) = entry.get("type").and_then(Value::as_str) else {
        return;
    };
    let (field, available, label) = match kind {
        "agent" => (
            "agentId",
            catalog
                .agents
                .contains(entry["agentId"].as_str().unwrap_or_default()),
            "agent",
        ),
        "tool" => (
            "toolId",
            catalog
                .tools
                .contains_key(entry["toolId"].as_str().unwrap_or_default()),
            "tool",
        ),
        "classifier" => (
            "classifierId",
            catalog
                .classifiers
                .contains(entry["classifierId"].as_str().unwrap_or_default()),
            "classifier",
        ),
        "workflow" => (
            "workflowId",
            catalog
                .workflows
                .contains_key(entry["workflowId"].as_str().unwrap_or_default()),
            "workflow",
        ),
        _ => return,
    };
    if kind == "workflow" && entry.get(field).and_then(Value::as_str) == Some(current_id) {
        return;
    }
    if !available {
        let id = entry.get(field).and_then(Value::as_str).unwrap_or_default();
        let message = match kind {
            "agent" if catalog.tools.contains_key(id) => format!(
                "Step declares {{ type: \"agent\", agentId: \"{id}\" }} but \"{id}\" is a registered TOOL, not an agent. Change this entry to {{ type: \"tool\", toolId: \"{id}\" }}."
            ),
            "tool" if catalog.agents.contains(id) => format!(
                "Step declares {{ type: \"tool\", toolId: \"{id}\" }} but \"{id}\" is a registered AGENT, not a tool. Change this entry to {{ type: \"agent\", agentId: \"{id}\" }}."
            ),
            "classifier" => {
                let available = catalog
                    .classifiers
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "Step declares classifierId \"{id}\" which is not a registered classifier.{}",
                    if available.is_empty() {
                        String::new()
                    } else {
                        format!(" Available classifiers: {available}.")
                    }
                )
            }
            "workflow" => {
                format!("Step declares workflowId \"{id}\" which is not a registered workflow.")
            }
            _ => format!("Step declares {label} id \"{id}\" which is not a registered {label}."),
        };
        issues.push(issue(
            "missing-reference",
            &format!("{path}.{field}"),
            &message,
        ));
    }
}

fn validate_dependency_order(members: &[Definition<'_>]) -> Result<(), String> {
    let mut waiting = HashMap::new();
    let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
    for member in members {
        waiting.insert(member.id, 0usize);
    }
    for member in members {
        for dependency in
            mastra_contracts::workflow_dynamic_graph::collect_nested_workflow_ids(member.graph)
        {
            if waiting.contains_key(dependency) {
                *waiting.entry(member.id).or_default() += 1;
                dependents.entry(dependency).or_default().push(member.id);
            }
        }
    }
    let mut ready = waiting
        .iter()
        .filter_map(|(&id, &count)| (count == 0).then_some(id))
        .collect::<Vec<_>>();
    while let Some(id) = ready.pop() {
        if let Some(children) = dependents.remove(id) {
            for child in children {
                if let Some(count) = waiting.get_mut(child) {
                    *count -= 1;
                    if *count == 0 {
                        ready.push(child);
                    }
                }
            }
        }
    }
    let mut circular = waiting
        .into_iter()
        .filter_map(|(id, count)| (count != 0).then_some(id))
        .collect::<Vec<_>>();
    if circular.is_empty() {
        return Ok(());
    }
    circular.sort_unstable();
    Err(format!(
        "Dynamic workflow bundle has a circular nested-workflow dependency among: {}.",
        circular.join(", ")
    ))
}
fn issue_from_value(value: Value) -> Option<Issue> {
    Some(Issue {
        code: value.get("code")?.as_str()?.to_owned(),
        path: value.get("path")?.as_str()?.to_owned(),
        message: value.get("message")?.as_str()?.to_owned(),
    })
}

fn issue(code: &str, path: &str, message: &str) -> Issue {
    Issue {
        code: code.to_owned(),
        path: path.to_owned(),
        message: message.to_owned(),
    }
}
