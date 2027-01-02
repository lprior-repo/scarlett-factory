mod dag;
pub mod inputs;
mod node;
mod routes;
mod serial;
mod workspace;

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::check::{CheckedGraph, check_yaml};
use crate::graph::{Graph, Scope};
use crate::ids::{NodeId, ScopeId};
use crate::limits::MAX_GRAPH_NODES;
use crate::yaml_guard::{self, Error, Location};

pub fn load(source: &str) -> Result<CheckedGraph, Error> {
    compile(source)
}

pub fn parse(source: &str) -> Result<CheckedGraph, Error> {
    compile(source)
}

struct Source(BTreeMap<String, Location>);

fn pointer(name: &str) -> String {
    let escaped = name.replace('~', "~0");
    escaped.replace('/', "~1")
}

impl Source {
    fn error(&self, path: &str, message: impl Into<String>) -> Error {
        let text = message.into();
        let mut current = path;
        let mut location = Location { line: 1, column: 1 };
        for _ in 0..1024 {
            if let Some(found) = self.0.get(current) { location = *found; break; }
            let Some((parent, _)) = current.rsplit_once('/') else { break; };
            current = parent;
        }
        Error {
            message: text,
            line: location.line,
            column: location.column,
        }
    }

    fn node(&self, name: &str, message: impl Into<String>) -> Error {
        let path = format!("/nodes/{}", pointer(name));
        self.error(&path, message)
    }
}

fn source_too_large() -> Error {
    Error {
        message: "source too large".to_owned(),
        line: 1,
        column: 1,
    }
}

fn validate_root_keys(at: &Source, root: &Map<String, Value>) -> Result<(), Error> {
    for key in root.keys() {
        let known = matches!(
            key.as_str(),
            "name" | "nodes" | "scopes" | "entry" | "entries" | "finish" | "params" | "env" | "inputs" | "goal" | "pull_request"
        );
        if !known {
            return Err(at.error(
                &format!("/{}", pointer(key)),
                format!("unknown workflow key {key}"),
            ));
        }
    }
    Ok(())
}

fn validate_name(at: &Source, root: &Map<String, Value>) -> Result<(), Error> {
    if root.get("goal").is_some_and(|value| !value.is_string() && !value.is_null()) {
        return Err(at.error("/goal", "goal must be text"));
    }
    if root.get("pull_request").is_some_and(|value| {
        !value.is_null() && value.as_object().is_none_or(|config| {
            config.get("enabled").is_some_and(|enabled| !enabled.is_boolean())
        })
    }) {
        return Err(at.error("/pull_request", "pull_request must be a mapping with a boolean enabled field"));
    }
    let bad = root
        .get("name")
        .is_some_and(|value| value.as_str().is_none_or(|name| name.trim().is_empty()));
    if bad {
        return Err(at.error("/name", "name must be a nonblank string"));
    }
    Ok(())
}

fn extract_nodes(at: &Source, root: &mut Map<String, Value>) -> Result<Map<String, Value>, Error> {
    let taken = root.remove("nodes");
    let Some(Value::Object(nodes)) = taken else {
        return Err(at.error("/nodes", "nodes must be a mapping"));
    };
    if nodes.is_empty() || nodes.len() > MAX_GRAPH_NODES {
        return Err(at.error("/nodes", "invalid node count"));
    }
    for (name, value) in &nodes {
        if name.trim().is_empty() || !value.is_object() {
            return Err(at.node(name, "expected named node mapping"));
        }
    }
    Ok(nodes)
}

fn declared_name(
    at: &Source,
    nodes: &Map<String, Value>,
    value: &Value,
    path: &str,
) -> Result<String, Error> {
    let Some(name) = value.as_str() else {
        return Err(at.error(path, "unknown node"));
    };
    if !nodes.contains_key(name) {
        return Err(at.error(path, "unknown node"));
    }
    Ok(name.to_owned())
}

fn parse_entries(
    at: &Source,
    nodes: &Map<String, Value>,
    root: &Map<String, Value>,
) -> Result<Option<Vec<String>>, Error> {
    match (root.get("entry"), root.get("entries")) {
        (Some(_), Some(_)) => Err(at.error("/entries", "use entry or entries, not both")),
        (Some(value), None) => Ok(Some(vec![declared_name(at, nodes, value, "/entry")?])),
        (None, Some(Value::Array(values))) => {
            if values.is_empty() {
                return Err(at.error("/entries", "entries must be a nonempty list"));
            }
            values
                .iter()
                .enumerate()
                .map(|(index, value)| declared_name(at, nodes, value, &format!("/entries/{index}")))
                .collect::<Result<Vec<_>, _>>()
                .map(Some)
        }
        (None, Some(_)) => Err(at.error("/entries", "entries must be a nonempty list")),
        (None, None) => Ok(None),
    }
}

fn parse_finish(
    at: &Source,
    nodes: &Map<String, Value>,
    root: &Map<String, Value>,
) -> Result<Option<String>, Error> {
    root.get("finish")
        .map(|value| declared_name(at, nodes, value, "/finish"))
        .transpose()
}

fn lower_nodes(
    at: &Source,
    nodes: &mut Map<String, Value>,
) -> Result<BTreeMap<String, String>, Error> {
    serial::lower(nodes).map_err(|message| match message.split_once(": ") {
        Some((name, detail)) => at.node(name, detail),
        None => at.error("/nodes", message),
    })
}

fn apply_params_env(
    at: &Source,
    root: &mut Map<String, Value>,
    graph: &mut Graph,
) -> Result<(), Error> {
    for key in ["params", "env"] {
        let Some(value) = root.get(key) else {
            continue;
        };
        let Some(values) = value.as_object() else {
            return Err(at.error(
                &format!("/{}", pointer(key)),
                format!("{key} must be a mapping"),
            ));
        };
        if key == "params" {
            graph.params = values.clone();
        } else {
            graph.env = values.clone();
        }
    }
    inputs::declare(at, root, &mut graph.params)
}

fn build_ids(at: &Source, nodes: &Map<String, Value>) -> Result<BTreeMap<String, NodeId>, Error> {
    nodes
        .keys()
        .enumerate()
        .map(|(index, name)| {
            let id = u32::try_from(index)
                .map(NodeId::new)
                .map_err(|_| at.error("/nodes", "node index exceeds the supported range"))?;
            Ok((name.to_owned(), id))
        })
        .collect()
}

fn build_nodes(
    at: &Source,
    nodes: &mut Map<String, Value>,
    ids: &BTreeMap<String, NodeId>,
    scopes: &BTreeMap<String, ScopeId>,
    graph: &mut Graph,
) -> Result<(), Error> {
    graph.nodes.reserve(nodes.len());
    for (index, (name, value)) in nodes.iter_mut().enumerate() {
        let Some(fields) = value.as_object() else {
            return Err(at.node(name, "node must be a mapping"));
        };
        let mut definition =
            node::parse(name, fields, ids, scopes).map_err(|reason| at.node(name, reason))?;
        definition.fresh_workspace = fields
            .get("fresh_workspace")
            .and_then(Value::as_bool)
            .unwrap_or_default();
        let from = u32::try_from(index)
            .map(NodeId::new)
            .map_err(|_| at.node(name, "node index exceeds the supported range"))?;
        definition.groups = routes::parse(from, fields, ids, &mut graph.edges)
            .map_err(|reason| at.node(name, reason))?;
        graph.nodes.push(definition);
    }
    Ok(())
}

fn resolve_name(at: &Source, ids: &BTreeMap<String, NodeId>, name: &str) -> Result<NodeId, Error> {
    ids.get(name)
        .copied()
        .ok_or_else(|| at.node(name, "unknown node"))
}

fn build_finish(
    at: &Source,
    ids: &BTreeMap<String, NodeId>,
    finish: Option<String>,
) -> Result<Option<NodeId>, Error> {
    finish.map(|name| resolve_name(at, ids, &name)).transpose()
}

fn default_entries(at: &Source, graph: &Graph) -> Result<Vec<NodeId>, Error> {
    let mut inbound = vec![false; graph.nodes.len()];
    for edge in &graph.edges {
        if !edge.back
            && !(edge.restart && edge.from == edge.to)
            && let Some(flag) = inbound.get_mut(edge.to.as_usize())
        {
            *flag = true;
        }
    }
    inbound
        .into_iter()
        .enumerate()
        .filter(|(_, inbound)| !inbound)
        .map(|(index, _)| {
            u32::try_from(index)
                .map(NodeId::new)
                .map_err(|_| at.error("/nodes", "node index exceeds the supported range"))
        })
        .collect()
}

fn build_entries(
    at: &Source,
    ids: &BTreeMap<String, NodeId>,
    graph: &mut Graph,
    entries: Option<Vec<String>>,
    redirects: &BTreeMap<String, String>,
) -> Result<(), Error> {
    let Some(entries) = entries else {
        graph.entries = default_entries(at, graph)?;
        return Ok(());
    };
    let mut resolved = Vec::with_capacity(entries.len());
    for name in entries {
        let target = redirects.get(&name).unwrap_or(&name);
        resolved.push(resolve_name(at, ids, target)?);
    }
    graph.entries = resolved;
    Ok(())
}

fn check_graph(
    at: &Source,
    nodes: &Map<String, Value>,
    graph: Graph,
) -> Result<CheckedGraph, Error> {
    check_yaml(graph).map_err(|issues| {
        let Some(issue) = issues.first() else {
            return at.error("/nodes", "invalid workflow");
        };
        let message = if issue.code == "ScopeReentry" {
            "scope reentry requires fresh_workspace: true"
        } else {
            issue.code
        };
        let found = issue.node.and_then(|id| nodes.keys().nth(id.as_usize()));
        match found {
            Some(name) => at.node(name, message),
            None => at.error("/nodes", message),
        }
    })
}

fn validate_fresh_workspaces(
    at: &Source,
    graph: &Graph,
    nodes: &Map<String, Value>,
) -> Result<(), Error> {
    let fresh = nodes
        .values()
        .map(|node| {
            node.get("fresh_workspace")
                .and_then(Value::as_bool)
                .unwrap_or_default()
        })
        .collect::<Vec<_>>();
    workspace::require_fresh(graph, &fresh).map_err(|index| {
        let name = graph
            .nodes
            .get(index)
            .map(|node| node.name.as_str())
            .unwrap_or("nodes");
        at.node(name, "fresh_workspace is required for scope reentry")
    })
}

fn compile(source: &str) -> Result<CheckedGraph, Error> {
    if source.len() > 1_000_000 {
        return Err(source_too_large());
    }
    let document = yaml_guard::parse(source)?;
    let mut at = Source(document.locations);
    let Value::Object(mut root) = document.value else {
        return Err(at.error("", "workflow must be a mapping"));
    };
    if root.contains_key("steps") { dag::lower(&mut at, &mut root)?; }
    if let Some(goal) = root.remove("goal")
        && goal.as_str().is_none_or(|text| text.trim().is_empty())
    {
        return Err(at.error("/goal", "goal must be a nonblank string"));
    }
    let stall = root.remove("stall_timeout")
        .map(|value| node::duration(&value, "stall_timeout"))
        .transpose().map_err(|error| at.error("/stall_timeout", error))?;
    let retry = root.remove("retry")
        .map(|value| node::parse_retry(&value))
        .transpose().map_err(|error| at.error("/retry", error))?;
    if retry.as_ref().is_some_and(|policy| policy.attempts > 100) {
        return Err(at.error("/retry", "retry.attempts exceeds the supported maximum of 100"));
    }
    validate_root_keys(&at, &root)?;
    validate_name(&at, &root)?;
    let mut nodes = extract_nodes(&at, &mut root)?;
    let entries = parse_entries(&at, &nodes, &root)?;
    let finish = parse_finish(&at, &nodes, &root)?;
    let redirects = lower_nodes(&at, &mut nodes)?;
    let mut graph = Graph::default();
    apply_params_env(&at, &mut root, &mut graph)?;
    let scopes = parse_scopes(root.get("scopes"), &mut graph.scopes, &at)?;
    let ids = build_ids(&at, &nodes)?;
    build_nodes(&at, &mut nodes, &ids, &scopes, &mut graph)?;
    for node in &mut graph.nodes {
        node.run_stall_ms = stall;
        if let Some(policy) = &retry
            && nodes.get(&node.name).and_then(Value::as_object)
                .is_some_and(|fields| !fields.contains_key("retry"))
        {
            node.retry = policy.clone();
        }
    }
    validate_fresh_workspaces(&at, &graph, &nodes)?;
    graph.finish = build_finish(&at, &ids, finish)?;
    build_entries(&at, &ids, &mut graph, entries, &redirects)?;
    check_graph(&at, &nodes, graph)
}

fn collect_array_definitions<'a>(
    at: &Source,
    names: &'a [Value],
    definitions: &mut Vec<(&'a str, &'a str)>,
) -> Result<(), Error> {
    for (index, name) in names.iter().enumerate() {
        let Some(name) = name.as_str() else {
            return Err(at.error(&format!("/scopes/{index}"), "expected scope name"));
        };
        definitions.push((name, "root"));
    }
    Ok(())
}

fn collect_object_definitions<'a>(
    at: &Source,
    map: &'a Map<String, Value>,
    definitions: &mut Vec<(&'a str, &'a str)>,
) -> Result<(), Error> {
    for (name, definition) in map {
        let parent = scope_parent(at, name, definition)?;
        definitions.push((name.as_str(), parent));
    }
    Ok(())
}

fn scope_parent<'a>(at: &Source, name: &str, definition: &'a Value) -> Result<&'a str, Error> {
    match definition {
        Value::Null => Ok("root"),
        Value::Object(fields) if fields.is_empty() => Ok("root"),
        Value::Object(fields) if fields.len() == 1 => {
            let parent = fields.get("parent").and_then(Value::as_str);
            let Some(parent) = parent else {
                return Err(at.error(
                    &format!("/scopes/{}/parent", pointer(name)),
                    "expected parent scope name",
                ));
            };
            Ok(parent)
        }
        _ => Err(at.error(
            &format!("/scopes/{}", pointer(name)),
            "invalid scope definition",
        )),
    }
}

fn register_scope_definitions(
    at: &Source,
    definitions: &[(&str, &str)],
    ids: &mut BTreeMap<String, ScopeId>,
) -> Result<(), Error> {
    for &(name, _) in definitions {
        if name.trim().is_empty() || ids.contains_key(name) {
            return Err(at.error("/scopes", "invalid or duplicate scope"));
        }
        let id = u32::try_from(ids.len())
            .map(ScopeId::new)
            .map_err(|_| at.error("/scopes", "scope index exceeds the supported range"))?;
        ids.insert(name.to_owned(), id);
    }
    Ok(())
}

fn push_scope_definitions(
    at: &Source,
    definitions: &[(&str, &str)],
    ids: &BTreeMap<String, ScopeId>,
    scopes: &mut Vec<Scope>,
) -> Result<(), Error> {
    for &(name, parent) in definitions {
        let id = ids.get(parent).copied().ok_or_else(|| {
            at.error(
                &format!("/scopes/{}/parent", pointer(name)),
                "unknown scope parent",
            )
        })?;
        scopes.push(Scope {
            name: name.to_owned(),
            parent: Some(id),
        });
    }
    Ok(())
}

fn parse_scopes(
    value: Option<&Value>,
    scopes: &mut Vec<Scope>,
    at: &Source,
) -> Result<BTreeMap<String, ScopeId>, Error> {
    let mut ids = BTreeMap::from([("root".to_owned(), ScopeId::new(0))]);
    let mut definitions = Vec::new();
    match value {
        None => return Ok(ids),
        Some(Value::Array(names)) => collect_array_definitions(at, names, &mut definitions)?,
        Some(Value::Object(map)) => collect_object_definitions(at, map, &mut definitions)?,
        Some(_) => return Err(at.error("/scopes", "scopes must be a mapping or list")),
    }
    if definitions.len() >= MAX_GRAPH_NODES {
        return Err(at.error("/scopes", "scope limit exceeded"));
    }
    register_scope_definitions(at, &definitions, &mut ids)?;
    push_scope_definitions(at, &definitions, &ids, scopes)?;
    Ok(ids)
}
