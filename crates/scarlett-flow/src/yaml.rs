mod node;
mod routes;
mod serial;
mod workspace;

use std::collections::BTreeMap;

use serde_json::Value;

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
    name.replace('~', "~0").replace('/', "~1")
}

impl Source {
    fn error(&self, path: &str, message: impl Into<String>) -> Error {
        let mut path = path;
        let location = loop {
            if let Some(location) = self.0.get(path) {
                break *location;
            }
            let Some((parent, _)) = path.rsplit_once('/') else {
                break Location { line: 1, column: 1 };
            };
            path = parent;
        };
        Error {
            message: message.into(),
            line: location.line,
            column: location.column,
        }
    }

    fn node(&self, name: &str, message: impl Into<String>) -> Error {
        self.error(&format!("/nodes/{}", pointer(name)), message)
    }
}

fn compile(source: &str) -> Result<CheckedGraph, Error> {
    let document = yaml_guard::parse(source)?;
    let at = Source(document.locations);
    let Value::Object(mut root) = document.value else {
        return Err(at.error("", "workflow must be a mapping"));
    };
    for key in root.keys() {
        if !matches!(
            key.as_str(),
            "name" | "nodes" | "scopes" | "entry" | "entries" | "finish" | "params" | "env"
        ) {
            return Err(at.error(
                &format!("/{}", pointer(key)),
                format!("unknown workflow key {key}"),
            ));
        }
    }
    if root
        .get("name")
        .is_some_and(|value| value.as_str().is_none_or(|name| name.trim().is_empty()))
    {
        return Err(at.error("/name", "name must be a nonblank string"));
    }
    let Some(Value::Object(mut nodes)) = root.remove("nodes") else {
        return Err(at.error("/nodes", "nodes must be a mapping"));
    };
    if nodes.is_empty() || nodes.len() > MAX_GRAPH_NODES {
        return Err(at.error("/nodes", "invalid node count"));
    }
    for (name, node) in &nodes {
        if name.trim().is_empty() || !node.is_object() {
            return Err(at.node(name, "expected named node mapping"));
        }
    }
    let declared = |value: &Value, path: &str| -> Result<String, Error> {
        value
            .as_str()
            .filter(|name| nodes.contains_key(*name))
            .map(str::to_owned)
            .ok_or_else(|| at.error(path, "unknown node"))
    };
    let entries = match (root.get("entry"), root.get("entries")) {
        (Some(_), Some(_)) => return Err(at.error("/entries", "use entry or entries, not both")),
        (Some(value), None) => Some(vec![declared(value, "/entry")?]),
        (None, Some(Value::Array(values))) if !values.is_empty() => Some(
            values
                .iter()
                .enumerate()
                .map(|(i, value)| declared(value, &format!("/entries/{i}")))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        (None, Some(_)) => return Err(at.error("/entries", "entries must be a nonempty list")),
        (None, None) => None,
    };
    let finish = root
        .get("finish")
        .map(|value| declared(value, "/finish"))
        .transpose()?;
    let redirects =
        serial::lower(&mut nodes).map_err(|message| match message.split_once(": ") {
            Some((name, detail)) => at.node(name, detail),
            None => at.error("/nodes", message),
        })?;
    if nodes.len() > MAX_GRAPH_NODES {
        return Err(at.error("/nodes", "node limit exceeded after lowering"));
    }
    let mut graph = Graph::default();
    for key in ["params", "env"] {
        if let Some(value) = root.get(key) {
            let values = value.as_object().ok_or_else(|| {
                at.error(
                    &format!("/{}", pointer(key)),
                    format!("{key} must be a mapping"),
                )
            })?;
            if key == "params" {
                graph.params = values.clone();
            } else {
                graph.env = values.clone();
            }
        }
    }
    let scopes = parse_scopes(root.get("scopes"), &mut graph.scopes, &at)?;
    let ids: BTreeMap<_, _> = nodes
        .keys()
        .enumerate()
        .map(|(index, name)| (name.to_owned(), NodeId::new(index as u32)))
        .collect();
    graph.nodes.reserve(nodes.len());
    for (index, (name, value)) in nodes.iter().enumerate() {
        let fields = value
            .as_object()
            .ok_or_else(|| at.node(name, "node must be a mapping"))?;
        let mut definition =
            node::parse(name, fields, &ids, &scopes).map_err(|reason| at.node(name, reason))?;
        definition.fresh_workspace = fields
            .get("fresh_workspace")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let from = NodeId::new(index as u32);
        definition.groups = routes::parse(from, fields, &ids, &mut graph.edges)
            .map_err(|reason| at.node(name, reason))?;
        graph.nodes.push(definition);
    }
    let resolve = |name: &str| {
        ids.get(name)
            .copied()
            .ok_or_else(|| at.node(name, "unknown node"))
    };
    graph.finish = finish.as_deref().map(resolve).transpose()?;
    graph.entries = if let Some(entries) = entries {
        entries
            .iter()
            .map(|name| resolve(redirects.get(name).unwrap_or(name)))
            .collect::<Result<_, _>>()?
    } else {
        let mut inbound = vec![false; graph.nodes.len()];
        for edge in &graph.edges {
            if !edge.back && !(edge.restart && edge.from == edge.to) {
                inbound[edge.to.as_usize()] = true;
            }
        }
        inbound
            .iter()
            .enumerate()
            .filter(|(_, incoming)| !**incoming)
            .map(|(index, _)| NodeId::new(index as u32))
            .collect()
    };
    let checked = check_yaml(graph).map_err(|issues| {
        let Some(issue) = issues.first() else {
            return at.error("/nodes", "invalid workflow");
        };
        let message = if issue.code == "ScopeReentry" {
            "scope reentry requires fresh_workspace: true"
        } else {
            issue.code
        };
        match issue.node.and_then(|id| nodes.keys().nth(id.as_usize())) {
            Some(name) => at.node(name, message),
            None => at.error("/nodes", message),
        }
    })?;
    Ok(checked)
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
        Some(Value::Array(names)) => {
            for (index, name) in names.iter().enumerate() {
                let name = name
                    .as_str()
                    .ok_or_else(|| at.error(&format!("/scopes/{index}"), "expected scope name"))?;
                definitions.push((name, "root"));
            }
        }
        Some(Value::Object(map)) => {
            for (name, definition) in map {
                let parent = match definition {
                    Value::Null => "root",
                    Value::Object(fields) if fields.is_empty() => "root",
                    Value::Object(fields) if fields.len() == 1 => fields
                        .get("parent")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            at.error(
                                &format!("/scopes/{}/parent", pointer(name)),
                                "expected parent scope name",
                            )
                        })?,
                    _ => {
                        return Err(at.error(
                            &format!("/scopes/{}", pointer(name)),
                            "invalid scope definition",
                        ));
                    }
                };
                definitions.push((name.as_str(), parent));
            }
        }
        _ => return Err(at.error("/scopes", "scopes must be a mapping or list")),
    }
    if definitions.len() >= MAX_GRAPH_NODES {
        return Err(at.error("/scopes", "scope limit exceeded"));
    }
    for &(name, _) in &definitions {
        if name.trim().is_empty()
            || ids
                .insert(name.to_owned(), ScopeId::new(ids.len() as u32))
                .is_some()
        {
            return Err(at.error("/scopes", "invalid or duplicate scope"));
        }
    }
    for (name, parent) in definitions {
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
    Ok(ids)
}
