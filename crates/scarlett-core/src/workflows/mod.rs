use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::{Map, Value, json};
pub mod dependencies;
pub mod engine;
mod entries;
mod flow;
pub mod mapping;
pub mod predicate;
use entries::{validate_entry, validate_schema};
use flow::infer_graph_schemas;

#[derive(Clone, Copy)]
pub struct Evaluation<'a> {
    pub init_data: &'a Value,
    pub state: &'a Value,
    pub request_context: &'a Value,
    pub step_results: &'a std::collections::BTreeMap<String, Value>,
}

use crate::contracts::workflow_dynamic_graph::{
    for_each_single_step_entry, for_each_single_step_entry_with_path,
};

#[derive(Clone)]
struct Definition<'a> {
    engine: engine::Engine,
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
    classifier_schemas: HashMap<String, Value>,
    workflows: HashMap<String, (Value, Value)>,
}

pub struct Preflight<'a> {
    members: Vec<Definition<'a>>,
    catalog: Catalog,
    pub workflows: HashSet<&'a str>,
    pub agents: HashSet<&'a str>,
}

pub fn prepare<'a>(
    config: &'a Value,
    registry: &Value,
    classifiers: Option<Value>,
) -> Result<Preflight<'a>, String> {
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

    let catalog = registry_catalog(registry, classifiers);
    let mut refs = HashSet::new();
    let mut agents = HashSet::new();
    for member in &members {
        for_each_single_step_entry(member.graph, |entry| {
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
    Ok(Preflight {
        members,
        catalog,
        workflows: refs,
        agents,
    })
}

impl Preflight<'_> {
    pub fn resolve_workflow(&mut self, id: String, input: Value, output: Value) {
        self.catalog.workflows.insert(id, (input, output));
    }

    pub fn resolve_agents(&mut self, ids: Vec<String>) {
        self.catalog.agents.extend(ids);
    }

    pub fn finish(self) -> Result<Vec<usize>, String> {
        let Self {
            members,
            mut catalog,
            ..
        } = self;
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

        let order = dependency_order(&members)?;
        if issues.is_empty() {
            Ok(order)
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
                "authorId",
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
    let admitted_engine = engine::admit(value).map_err(|message| {
        if prefix.is_empty() {
            message
        } else {
            format!("{prefix} {message}")
        }
    })?;
    Ok(Definition {
        engine: admitted_engine,
        state: object.get("stateSchema"),
        request_context: object.get("requestContextSchema"),
        id,
        input: &object["inputSchema"],
        output: &object["outputSchema"],
        graph,
    })
}

fn registry_catalog(registry: &Value, classifiers: Option<Value>) -> Catalog {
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
    let classifier_schemas = classifier_schemas(classifiers);
    Catalog {
        agents,
        tools,
        classifier_schemas,
        workflows: HashMap::new(),
    }
}

fn classifier_schemas(listing: Option<Value>) -> HashMap<String, Value> {
    let definitions = listing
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
        Some((id, output))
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
        crate::contracts::workflow_structure::validate_workflow_structure(member.id, member.graph)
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

        validate_entry(
            entry,
            &path,
            true,
            issues,
            matches!(member.engine, engine::Engine::ScarlettV1),
        );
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
                .classifier_schemas
                .contains_key(entry["classifierId"].as_str().unwrap_or_default()),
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
                let mut available = catalog
                    .classifier_schemas
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                available.sort_unstable();
                let available = available.join(", ");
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

/// The maximum number of graph children admitted in one execution batch.
const MAX_EXECUTION_CONCURRENCY: u64 = 32;

/// Plan ordered graph batches without allocating or cloning the input items.
///
/// Missing or out-of-range concurrency follows the runtime graph contract: absent values use the
/// maximum, and supplied values are clamped to `1..=MAX_EXECUTION_CONCURRENCY`.
pub fn execution_batches<T>(
    items: &[T],
    requested_concurrency: Option<u64>,
) -> impl Iterator<Item = &[T]> {
    let concurrency = requested_concurrency
        .unwrap_or(MAX_EXECUTION_CONCURRENCY)
        .clamp(1, MAX_EXECUTION_CONCURRENCY) as usize;
    items.chunks(concurrency)
}

#[cfg(test)]
mod execution_batches_tests {
    use super::execution_batches;

    #[test]
    fn batches_preserve_order_and_clamp_concurrency_limits() {
        let values: Vec<_> = (0..65).collect();
        for (requested, size) in [
            (None, 32),
            (Some(0), 1),
            (Some(1), 1),
            (Some(32), 32),
            (Some(33), 32),
            (Some(u64::MAX), 32),
        ] {
            let batches: Vec<Vec<_>> = execution_batches(&values, requested)
                .map(|batch| batch.to_vec())
                .collect();
            let flattened: Vec<_> = batches.iter().flatten().copied().collect();
            assert_eq!(flattened, values);
            assert_eq!(batches.len(), values.len().div_ceil(size));
            assert_eq!(batches.first().map(Vec::len), Some(size.min(values.len())));
            assert!(
                batches
                    .iter()
                    .all(|batch| !batch.is_empty() && batch.len() <= size)
            );
        }
    }

    #[test]
    fn empty_input_has_no_batches() {
        assert_eq!(execution_batches::<u8>(&[], None).count(), 0);
    }
}

// Always select the lowest input index currently eligible, so peer order is stable.
fn dependency_order(members: &[Definition<'_>]) -> Result<Vec<usize>, String> {
    let indices: HashMap<_, _> = members
        .iter()
        .enumerate()
        .map(|(i, member)| (member.id, i))
        .collect();
    let mut remaining = vec![0usize; members.len()];
    let mut children = vec![Vec::new(); members.len()];
    let mut ready = BTreeSet::new();

    for (index, member) in members.iter().enumerate() {
        let mut seen = HashSet::new();
        for_each_single_step_entry(member.graph, |entry| {
            if entry["type"] != "workflow" {
                return;
            }
            let Some(id) = entry["workflowId"].as_str() else {
                return;
            };
            if !seen.insert(id) {
                return;
            }
            if let Some(&dependency) = indices.get(id) {
                remaining[index] += 1;
                children[dependency].push(index);
            }
        });
        if dependency_eligible(remaining[index]) {
            ready.insert(index);
        }
    }

    let mut order = Vec::with_capacity(members.len());
    while let Some(parent) = ready.pop_first() {
        order.push(parent);
        for &child in &children[parent] {
            remaining[child] -= 1;
            if dependency_eligible(remaining[child]) {
                ready.insert(child);
            }
        }
    }
    if order.len() == members.len() {
        return Ok(order);
    }

    let mut circular: Vec<_> = members
        .iter()
        .zip(remaining)
        .filter_map(|(member, count)| (count > 0).then_some(member.id))
        .collect();
    circular.sort_unstable();
    Err(format!(
        "Dynamic workflow bundle has a circular nested-workflow dependency among: {}.",
        circular.join(", ")
    ))
}

fn dependency_eligible(remaining: usize) -> bool {
    u32::try_from(remaining).is_ok_and(|remaining| crate::guards::eligible(remaining, 1, 1))
}

#[cfg(test)]
mod foreach_concurrency_tests {
    use super::{execution_batches, prepare};
    use serde_json::{Value, json};

    fn definition(concurrency: Value) -> Value {
        json!({
            "id": "workflow",
            "inputSchema": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {"prompt": {"type": "string"}},
                    "required": ["prompt"]
                }
            },
            "outputSchema": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"]
                }
            },
            "graph": [{
                "type": "foreach",
                "opts": {"concurrency": concurrency},
                "step": {
                    "type": "agent",
                    "id": "child",
                    "agentId": "worker",
                    "outputSchema": {
                        "type": "object",
                        "properties": {"text": {"type": "string"}},
                        "required": ["text"]
                    }
                }
            }]
        })
    }

    fn finish(concurrency: Value) -> Result<(), String> {
        let config = definition(concurrency);
        prepare(&config, &json!({"agents": {"worker": {}}}), None)?
            .finish()
            .map(|_| ())
    }

    #[test]
    fn preflight_admits_u64_max_and_runtime_applies_the_documented_cap() {
        assert!(finish(json!(u64::MAX)).is_ok());

        let items = [(); 64];
        let mut batches = execution_batches(&items, Some(u64::MAX));
        assert_eq!(batches.next().map(|batch| batch.len()), Some(32));
        assert_eq!(batches.count(), 1);
    }

    #[test]
    fn preflight_rejects_nonpositive_and_fractional_concurrency() {
        for concurrency in [json!(0), json!(-1), json!(1.5)] {
            let error = finish(concurrency).expect_err("invalid concurrency must fail preflight");
            assert!(error.contains("[invalid-foreach] graph.0.opts.concurrency"));
        }
    }
}

#[cfg(test)]
mod dependency_order_tests {
    use super::{Definition, dependency_order, parse_definition};
    use serde_json::{Value, json};

    fn definitions(values: &[Value]) -> Vec<Definition<'_>> {
        values
            .iter()
            .map(|value| parse_definition(value, "").expect("valid fixture definition"))
            .collect()
    }

    #[test]
    fn repeated_nested_references_and_missing_references_keep_stable_peer_order() {
        let values = [
            json!({"id":"top","inputSchema":{},"outputSchema":{},"graph":[
                {"type":"parallel","steps":[
                    {"type":"workflow","workflowId":"z"},
                    {"type":"workflow","workflowId":"missing"}
                ]},
                {"type":"loop","step":{"type":"workflow","workflowId":"z"}}
            ]}),
            json!({"id":"peer-a","inputSchema":{},"outputSchema":{},"graph":[{"type":"step"}]}),
            json!({"id":"z","inputSchema":{},"outputSchema":{},"graph":[{"type":"step"}]}),
            json!({"id":"peer-b","inputSchema":{},"outputSchema":{},"graph":[
                {"type":"conditional","steps":[{"type":"workflow","workflowId":"peer-a"}]}
            ]}),
        ];
        let members = definitions(&values);
        let order = dependency_order(&members).expect("acyclic dependencies");
        let labels: Vec<_> = order.iter().map(|&index| members[index].id).collect();
        assert_eq!(labels, ["peer-a", "z", "top", "peer-b"]);
    }

    #[test]
    fn cycles_report_sorted_member_ids() {
        let values = [
            json!({"id":"zeta","inputSchema":{},"outputSchema":{},"graph":[{"type":"workflow","workflowId":"alpha"}]}),
            json!({"id":"alpha","inputSchema":{},"outputSchema":{},"graph":[{"type":"workflow","workflowId":"zeta"}]}),
        ];
        let members = definitions(&values);
        assert_eq!(
            dependency_order(&members).expect_err("cyclic dependencies"),
            "Dynamic workflow bundle has a circular nested-workflow dependency among: alpha, zeta."
        );
    }

    #[test]
    fn dependent_of_cycle_is_reported_as_stalled() {
        let values = [
            json!({"id":"dependent","inputSchema":{},"outputSchema":{},"graph":[{"type":"workflow","workflowId":"alpha"}]}),
            json!({"id":"alpha","inputSchema":{},"outputSchema":{},"graph":[{"type":"workflow","workflowId":"zeta"}]}),
            json!({"id":"zeta","inputSchema":{},"outputSchema":{},"graph":[{"type":"workflow","workflowId":"alpha"}]}),
        ];
        let members = definitions(&values);
        assert_eq!(
            dependency_order(&members).expect_err("cycle blocks dependent"),
            "Dynamic workflow bundle has a circular nested-workflow dependency among: alpha, dependent, zeta."
        );
    }
}

#[cfg(test)]
mod engine_admission_tests {
    use super::prepare;
    use serde_json::{Value, json};

    fn definition(metadata: Option<Value>, graph: Value) -> Value {
        let mut value = json!({"id":"sample","inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"graph":graph});
        if let Some(metadata) = metadata {
            value["metadata"] = metadata;
        }
        value
    }

    #[test]
    fn native_metadata_opt_in_finishes() {
        let config = definition(
            Some(json!({"scarlettEngine":"scarlett-v1"})),
            json!([{"type":"sleep","id":"pause","duration":1.0}]),
        );
        assert_eq!(
            prepare(&config, &json!({}), None).and_then(|preflight| preflight.finish()),
            Ok(vec![0])
        );
    }

    #[test]
    fn absent_metadata_preserves_legacy_admission() {
        let config = definition(None, json!([{"type":"sleep","id":"pause","duration":1.0}]));
        assert!(
            prepare(&config, &json!({}), None)
                .and_then(|preflight| preflight.finish())
                .is_ok()
        );
    }

    #[test]
    fn unknown_engine_in_dependency_is_rejected_during_prepare() {
        let mut config = definition(None, json!([{"type":"sleep","id":"pause","duration":1.0}]));
        config["dependencies"] = json!([definition(
            Some(json!({"scarlettEngine":"future-v2"})),
            json!([{"type":"sleep","id":"child","duration":1.0}])
        )]);
        assert_eq!(
            prepare(&config, &json!({}), None)
                .err()
                .expect("unknown dependency engine"),
            "dependencies Unknown Scarlett workflow engine \"future-v2\"."
        );
    }

    #[test]
    fn native_capability_is_rejected_for_valid_definition() {
        let config = definition(
            Some(json!({"scarlettEngine":"scarlett-v1"})),
            json!([{"type":"agent","id":"worker","agentId":"worker"}]),
        );
        assert!(prepare(&config, &json!({}), None).is_err());
    }

    #[test]
    fn native_schema_is_checked_by_legacy_validation() {
        let mut config = definition(
            Some(json!({"scarlettEngine":"scarlett-v1"})),
            json!([{"type":"sleep","id":"pause","duration":1.0}]),
        );
        config["inputSchema"] = json!({"type":"unsupported"});
        let error = prepare(&config, &json!({}), None)
            .expect("engine admission")
            .finish()
            .expect_err("invalid schema");
        assert!(error.contains("[unsupported-schema-keyword] inputSchema"));
    }

    #[test]
    fn native_parallel_timer_leaves_finish_cleanly() {
        let config = definition(
            Some(json!({"scarlettEngine":"scarlett-v1"})),
            json!([{"type":"parallel","id":"waits","steps":[
                {"type":"sleep","id":"short","duration":1.0},
                {"type":"sleepUntil","id":"later","date":"2030-01-01T00:00:00.000Z"}
            ]}]),
        );
        assert_eq!(
            prepare(&config, &json!({}), None).and_then(|preflight| preflight.finish()),
            Ok(vec![0])
        );
    }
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
