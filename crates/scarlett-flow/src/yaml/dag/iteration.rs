
mod each;
mod expression;
mod looping;

use super::{Dag, Error, Fields, MAX_GRAPH_NODES, Source};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MAX_ITEMS: u32 = 500;
const MAX_ITERATIONS: u32 = 1000;

const FORMS: [&str; 3] = ["for_each", "repeat", "reduce"];

struct Failure {
    field: &'static str,
    message: String,
}

fn fail(field: &'static str, message: impl Into<String>) -> Failure {
    Failure {
        field,
        message: message.into(),
    }
}

struct Lowered {
    nodes: Vec<(String, Fields)>,
    entry: String,
    links: Vec<(String, Vec<String>)>,
    producers: BTreeSet<String>,
    edges: u32,
    output: String,
}

pub(super) fn applies(step: &Value) -> bool {
    step.as_object()
        .is_some_and(|fields| FORMS.iter().any(|form| fields.contains_key(*form)))
}

pub(super) fn check_join(nodes: &Fields, needs: &[Value]) -> Result<(), &'static str> {
    if needs.len() < 2 {
        return Ok(());
    }
    let loop_result = |need: &Value| {
        need.as_str()
            .is_some_and(|name| nodes.contains_key(&format!("{name}__head")))
    };
    if needs.iter().any(loop_result) {
        return Err("a repeat or reduce result cannot be joined with other steps; run it alone before the join");
    }
    Ok(())
}

pub(super) fn add(dag: &mut Dag, at: &mut Source, step: Value, path: &str) -> Result<(), Error> {
    let Value::Object(mut fields) = step else {
        return Err(at.error(path, "expected a step mapping"));
    };
    if dag.finish.is_some() {
        return Err(at.error(path, "finish must be the last step"));
    }
    let Some(Value::String(id)) = fields.remove("id") else {
        return Err(at.error(path, "step requires id"));
    };
    if !super::identifier(&id) || dag.nodes.contains_key(&id) {
        return Err(at.error(path, "expected a unique identifier"));
    }
    let needs = fields.remove("needs");
    let forms: Vec<&str> = FORMS
        .iter()
        .copied()
        .filter(|form| fields.contains_key(*form))
        .collect();
    let [form] = forms[..] else {
        return Err(at.error(path, format!("step `{id}`: use exactly one of for_each, repeat, reduce")));
    };
    if fields.len() != 1 {
        return Err(at.error(
            path,
            format!("step `{id}`: {form} must be a standalone action"),
        ));
    }
    let located = |field: &str| {
        if field.is_empty() {
            format!("{path}/{form}")
        } else {
            format!("{path}/{form}/{field}")
        }
    };
    let Some(Value::Object(spec)) = fields.remove(form) else {
        return Err(at.error(&format!("{path}/{form}"), format!("step `{id}`: {form} must be a mapping")));
    };
    let lowered = match form {
        "for_each" => each::lower(&id, spec, &dag.outputs),
        "repeat" => looping::repeat(&id, spec, &dag.outputs),
        _ => looping::reduce(&id, spec, &dag.outputs),
    }
    .map_err(|failure| {
        at.error(
            &located(failure.field),
            format!("{form} step `{id}`: {}", failure.message),
        )
    })?;
    install(dag, at, path, &id, needs, lowered).map_err(|(field, message)| {
        at.error(&format!("{path}{field}"), format!("{form} step `{id}`: {message}"))
    })
}

type Rejected = (&'static str, String);

fn install(
    dag: &mut Dag,
    at: &mut Source,
    path: &str,
    id: &str,
    needs: Option<Value>,
    lowered: Lowered,
) -> Result<(), Rejected> {
    let total = dag.nodes.len().saturating_add(lowered.nodes.len());
    if total > MAX_GRAPH_NODES {
        return Err(("", "too many expanded steps".to_owned()));
    }
    if let Some((name, _)) = lowered.nodes.iter().find(|(name, _)| dag.nodes.contains_key(name)) {
        return Err(("", format!("generated node `{name}` collides with a step id")));
    }
    let needs = match needs {
        None => dag.previous.iter().map(|name| Value::from(name.as_str())).collect(),
        Some(Value::Array(values)) => values,
        Some(_) => return Err(("/needs", "needs must be a list of earlier step ids".to_owned())),
    };
    let added = dag.edges.checked_add(lowered.edges).ok_or(("", "too many edges".to_owned()))?;
    if added > dag.edge_limit {
        return Err(("", "too many edges".to_owned()));
    }
    dag.edges = added;
    dag.connect(&lowered.entry, &needs)
        .map_err(|error| ("/needs", error.to_owned()))?;
    let producers = lowered.producers.iter().map(String::as_str).collect();
    dag.check_dependencies(&lowered.entry, producers)
        .map_err(|error| ("", error.to_owned()))?;
    dag.bind_output(lowered.output.clone(), id)
        .map_err(|error| ("/output", error.to_owned()))?;
    for (node, parents) in lowered.links {
        dag.dependencies.insert(node, parents);
    }
    let location = at.0.get(path).copied();
    for (name, node) in lowered.nodes {
        if let Some(found) = location {
            at.0.insert(format!("/nodes/{}", super::pointer(&name)), found);
        }
        dag.nodes.insert(name, Value::Object(node));
    }
    dag.previous.clear();
    dag.previous.push(id.to_owned());
    Ok(())
}


fn positive(spec: &mut Fields, key: &'static str, max: u32) -> Result<u32, Failure> {
    let Some(value) = spec.remove(key) else {
        return Err(fail(key, format!("{key} is required")));
    };
    let number = value
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .filter(|number| (1..=max).contains(number));
    number.ok_or_else(|| fail(key, format!("{key} must be an integer from 1 to {max}")))
}

fn output_name(spec: &mut Fields) -> Result<String, Failure> {
    match spec.remove("output") {
        Some(Value::String(name)) if super::identifier(&name) => Ok(name),
        Some(_) => Err(fail("output", "output must be an identifier")),
        None => Err(fail("output", "output is required")),
    }
}

fn reject_unknown(spec: &Fields, allowed: &[&str]) -> Result<(), Failure> {
    match spec.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(fail(
            "",
            format!("unknown key `{key}`; expected one of {}", allowed.join(", ")),
        )),
        None => Ok(()),
    }
}

fn field_expression(
    outputs: &BTreeMap<String, String>,
    names: &expression::Names<'_>,
    spec: &mut Fields,
    key: &'static str,
    producers: &mut BTreeSet<String>,
) -> Result<String, Failure> {
    let Some(value) = spec.remove(key) else {
        return Err(fail(key, format!("{key} is required")));
    };
    let text = expression::literal_text(&value).map_err(|error| fail(key, error))?;
    expression::compile(outputs, names, &text, producers)
        .map_err(|error| fail(key, format!("{key}: {error}")))
}

fn check_literal_len(compiled: &str, max: u32) -> Result<(), Failure> {
    let limit = usize::try_from(max).unwrap_or(usize::MAX);
    match expression::literal_list_len(compiled) {
        Some(length) if length > limit => Err(fail(
            "items",
            format!("literal list has {length} items, more than max_items ({max})"),
        )),
        Some(_) | None => Ok(()),
    }
}

fn template(expression: &str) -> Value {
    Value::String(format!("${{{{ {expression} }}}}"))
}
