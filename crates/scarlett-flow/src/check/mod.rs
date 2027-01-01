mod cycles;
mod expressions;
mod identity;
mod joins;
mod regions;
mod routing;
mod scopes;
mod settings;
mod topology;

use std::collections::BTreeMap;
use std::fmt;

use crate::graph::Graph;
use crate::ids::NodeId;
use crate::program::Program;

#[must_use]
pub fn is_commit_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub code: &'static str,
    pub node: Option<NodeId>,
}

impl Issue {
    #[must_use]
    pub const fn new(code: &'static str, node: Option<NodeId>) -> Self {
        Self { code, node }
    }
}

#[derive(Clone)]
pub struct CheckedGraph {
    graph: Graph,
    digest: [u8; 32],
    warnings: Vec<Issue>,
    programs: BTreeMap<String, Program>,
}

impl fmt::Debug for CheckedGraph {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CheckedGraph")
            .field("nodes", &self.graph.nodes.len())
            .field("edges", &self.graph.edges.len())
            .field("scopes", &self.graph.scopes.len())
            .field("warnings", &self.warnings.len())
            .field("programs", &self.programs.len())
            .field("digest", &self.digest)
            .finish()
    }
}

impl CheckedGraph {
    #[must_use]
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    #[must_use]
    pub const fn digest(&self) -> [u8; 32] {
        self.digest
    }

    #[must_use]
    pub fn warnings(&self) -> &[Issue] {
        &self.warnings
    }

    #[must_use]
    pub fn programs(&self) -> &BTreeMap<String, Program> {
        &self.programs
    }

    #[must_use]
    pub fn into_graph(self) -> Graph {
        self.graph
    }

    pub(crate) fn into_parts(self) -> (Graph, BTreeMap<String, Program>) {
        (self.graph, self.programs)
    }
}

pub(crate) fn bound_configs(nodes: &mut [crate::graph::Node]) -> Result<(), Vec<Issue>> {
    let mut errors = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        let mut stack = vec![(&*node.config, 0usize, 0usize)];
        while let Some((value, depth, size)) = stack.pop() {
            let next_size = size.saturating_add(match value {
                serde_json::Value::Null => 4,
                serde_json::Value::Bool(_) => 5,
                serde_json::Value::Number(number) => number.to_string().len(),
                serde_json::Value::String(text) => text.len().saturating_add(2),
                serde_json::Value::Array(values) => 2usize.saturating_add(values.len()),
                serde_json::Value::Object(values) => 2usize.saturating_add(values.len()),
            });
            if depth > 256 {
                errors.push(Issue::new(
                    "InvalidSettings",
                    Some(NodeId::new(index as u32)),
                ));
                break;
            }
            if next_size > crate::limits::MAX_PAYLOAD_BYTES {
                errors.push(Issue::new("PayloadLimit", Some(NodeId::new(index as u32))));
                break;
            }
            match value {
                serde_json::Value::Array(values) => {
                    for child in values {
                        stack.push((child, depth.saturating_add(1), next_size));
                    }
                }
                serde_json::Value::Object(values) => {
                    for (key, child) in values {
                        let key_size = next_size.saturating_add(key.len()).saturating_add(2);
                        stack.push((child, depth.saturating_add(1), key_size));
                    }
                }
                _ => {}
            }
        }
    }
    if errors.is_empty() {
        return Ok(());
    }
    for node in nodes {
        let mut stack = vec![&*node.config];
        while let Some(value) = stack.pop() {
            match value {
                serde_json::Value::Array(values) => stack.extend(values.iter()),
                serde_json::Value::Object(values) => stack.extend(values.values()),
                _ => {}
            }
        }
    }
    Err(errors)
}

pub fn check(graph: Graph) -> Result<CheckedGraph, Vec<Issue>> {
    check_with_host_steps(graph, |_| false)
}

pub(crate) fn check_yaml(graph: Graph) -> Result<CheckedGraph, Vec<Issue>> {
    check_graph(graph, |_| false, true)
}

pub fn check_with_host_steps(
    graph: Graph,
    accepts: fn(&crate::graph::Node) -> bool,
) -> Result<CheckedGraph, Vec<Issue>> {
    check_graph(graph, accepts, false)
}

fn check_graph(
    mut graph: Graph,
    accepts: fn(&crate::graph::Node) -> bool,
    require_explicit_budget: bool,
) -> Result<CheckedGraph, Vec<Issue>> {
    if let Err(errors) = bound_configs(&mut graph.nodes) {
        return Err(errors);
    }
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    identity::inspect(&graph, &mut errors, &mut warnings);
    if !errors.is_empty() {
        return Err(errors);
    }
    routing::inspect(&graph, &mut errors, &mut warnings);
    if !errors.is_empty() {
        return Err(errors);
    }
    joins::inspect(&graph, &mut errors, &mut warnings);
    cycles::inspect(&graph, &mut errors, &mut warnings, require_explicit_budget);
    regions::inspect(&graph, &mut errors, &mut warnings);
    scopes::inspect(&graph, &mut errors, &mut warnings);
    settings::inspect(&graph, &mut errors, accepts);
    let mut programs = BTreeMap::new();
    expressions::inspect(&graph, &mut errors, &mut warnings, &mut programs);
    topology::inspect(&graph, &mut errors, &mut warnings);
    if !errors.is_empty() {
        return Err(errors);
    }
    let digest = match crate::graph::fingerprint(&graph) {
        Ok(value) => value,
        Err(_) => return Err(vec![Issue::new("DigestFailure", None)]),
    };
    Ok(CheckedGraph {
        graph,
        digest,
        warnings,
        programs,
    })
}
