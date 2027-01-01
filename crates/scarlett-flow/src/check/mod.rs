mod cycles;
mod expressions;
mod identity;
mod joins;
mod references;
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
use serde_json::Map;
use serde_json::Value;

const MAX_CONFIG_DEPTH: usize = 256;
const MAX_STACK_ENTRIES: usize = 1_000_000;

#[must_use]
pub fn is_commit_id(text: &str) -> bool {
    let length_is_valid = text.len() == 40 || text.len() == 64;
    let body_is_hex = text.bytes().all(|byte| byte.is_ascii_hexdigit());
    let valid = length_is_valid && body_is_hex;
    assert!(!valid || length_is_valid);
    assert!(!valid || text.is_ascii());
    valid
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub code: &'static str,
    pub node: Option<NodeId>,
}

impl Issue {
    #[must_use]
    pub const fn new(code: &'static str, node: Option<NodeId>) -> Self {
        assert!(!code.is_empty());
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

fn checked_add(left: usize, right: usize) -> Option<usize> {
    left.checked_add(right)
}

fn checked_add_option(left: usize, right: Option<usize>) -> Option<usize> {
    match right {
        Some(right) => checked_add(left, right),
        None => None,
    }
}

fn next_depth(depth: usize) -> Option<usize> {
    assert!(depth < usize::MAX);
    checked_add(depth, 1)
}

fn value_size(value: &Value, parent_size: usize) -> Option<usize> {
    assert!(parent_size < usize::MAX);
    match value {
        Value::Null => checked_add(parent_size, 4),
        Value::Bool(_) => checked_add(parent_size, 5),
        Value::Number(number) => checked_add(parent_size, number.to_string().len()),
        Value::String(text) => checked_add_option(parent_size, text.len().checked_add(2)),
        Value::Array(values) => checked_add_option(parent_size, values.len().checked_add(2)),
        Value::Object(values) => checked_add_option(parent_size, values.len().checked_add(2)),
    }
}

fn node_id_from_index(index: usize) -> Option<NodeId> {
    assert!(u32::try_from(index).is_ok());
    u32::try_from(index).ok().map(NodeId::new)
}

fn push_node_error(errors: &mut Vec<Issue>, code: &'static str, index: usize) {
    assert!(u32::try_from(index).is_ok());
    let node_id = node_id_from_index(index);
    let before_len = errors.len();
    errors.push(Issue::new(code, node_id));
    assert_eq!(errors.len(), before_len + 1);
}

fn push_array_children<'a>(
    stack: &mut Vec<(&'a Value, usize, usize)>,
    values: &'a Vec<Value>,
    depth: usize,
    next_size: usize,
) {
    for (index, child) in values.iter().enumerate() {
        if stack.len() >= MAX_STACK_ENTRIES {
            break;
        }
        let next_depth = match next_depth(depth) {
            Some(next_depth) => next_depth,
            None => break,
        };
        stack.push((child, next_depth, next_size));
        assert!(index < values.len());
    }
}

fn push_object_children<'a>(
    stack: &mut Vec<(&'a Value, usize, usize)>,
    values: &'a Map<String, Value>,
    depth: usize,
    next_size: usize,
) {
    for (key, child) in values {
        if stack.len() >= MAX_STACK_ENTRIES {
            break;
        }
        let next_depth = match next_depth(depth) {
            Some(next_depth) => next_depth,
            None => break,
        };
        let key_size = match checked_add_option(next_size, key.len().checked_add(2)) {
            Some(key_size) => key_size,
            None => break,
        };
        stack.push((child, next_depth, key_size));
    }
}

fn inspect_config_entry<'a>(
    stack: &mut Vec<(&'a Value, usize, usize)>,
    value: &'a Value,
    depth: usize,
    size: usize,
    node_index: usize,
    errors: &mut Vec<Issue>,
) {
    let next_size = match value_size(value, size) {
        Some(next_size) => next_size,
        None => {
            push_node_error(errors, "PayloadLimit", node_index);
            return;
        }
    };
    if depth > MAX_CONFIG_DEPTH {
        push_node_error(errors, "InvalidSettings", node_index);
        return;
    }
    if next_size > crate::limits::MAX_PAYLOAD_BYTES {
        push_node_error(errors, "PayloadLimit", node_index);
        return;
    }
    match value {
        Value::Array(values) => push_array_children(stack, values, depth, next_size),
        Value::Object(values) => push_object_children(stack, values, depth, next_size),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn inspect_config_stack<'a>(node_index: usize, root: &'a Value, errors: &mut Vec<Issue>) {
    assert!(u32::try_from(node_index).is_ok());
    let mut stack = Vec::new();
    stack.push((root, 0usize, 0usize));
    let mut visited = 0usize;
    while visited < MAX_STACK_ENTRIES {
        if stack.is_empty() {
            break;
        }
        let (value, depth, size) = match stack.pop() {
            Some(entry) => entry,
            None => break,
        };
        visited = match checked_add(visited, 1) {
            Some(next_visited) => next_visited,
            None => break,
        };
        let start_errors = errors.len();
        inspect_config_entry(&mut stack, value, depth, size, node_index, errors);
        if errors.len() > start_errors {
            break;
        }
    }
    assert!(visited <= MAX_STACK_ENTRIES);
}

pub(crate) fn bound_configs(nodes: &mut [crate::graph::Node]) -> Result<(), Vec<Issue>> {
    assert!(u32::try_from(nodes.len()).is_ok());
    let mut errors = Vec::new();
    let mut index = 0usize;
    while index < nodes.len() {
        let node = match nodes.get(index) {
            Some(node) => node,
            None => break,
        };
        inspect_config_stack(index, &node.config, &mut errors);
        index = match checked_add(index, 1) {
            Some(next_index) => next_index,
            None => break,
        };
    }
    if errors.is_empty() {
        return Ok(());
    }
    Err(errors)
}

pub fn check(graph: Graph) -> Result<CheckedGraph, Vec<Issue>> {
    check_with_host_steps(graph, |_| false)
}

pub(crate) fn check_yaml(graph: Graph) -> Result<CheckedGraph, Vec<Issue>> {
    check_graph(
        graph,
        |_| false,
        Strictness {
            explicit_budget: true,
            node_references: true,
        },
    )
}

pub fn check_with_host_steps(
    graph: Graph,
    accepts: fn(&crate::graph::Node) -> bool,
) -> Result<CheckedGraph, Vec<Issue>> {
    check_graph(graph, accepts, Strictness {
            explicit_budget: false,
            node_references: false,
        })
}

#[derive(Clone, Copy)]
struct Strictness {
    explicit_budget: bool,
    node_references: bool,
}

fn check_graph_bounded(mut graph: Graph) -> Result<Graph, Vec<Issue>> {
    bound_configs(&mut graph.nodes)?;
    Ok(graph)
}

fn inspect_identity_and_routing(
    graph: &Graph,
    errors: &mut Vec<Issue>,
    warnings: &mut Vec<Issue>,
) -> Result<(), Vec<Issue>> {
    identity::inspect(graph, errors, warnings);
    if !errors.is_empty() {
        return Err(std::mem::take(errors));
    }
    routing::inspect(graph, errors, warnings);
    if !errors.is_empty() {
        return Err(std::mem::take(errors));
    }
    Ok(())
}

fn inspect_remaining_stages(
    graph: &Graph,
    errors: &mut Vec<Issue>,
    warnings: &mut Vec<Issue>,
    programs: &mut BTreeMap<String, Program>,
    accepts: fn(&crate::graph::Node) -> bool,
    strictness: Strictness,
) -> Result<(), Vec<Issue>> {
    joins::inspect(graph, errors, warnings);
    cycles::inspect(graph, errors, warnings, strictness.explicit_budget);
    regions::inspect(graph, errors, warnings);
    scopes::inspect(graph, errors, warnings);
    settings::inspect(graph, errors, accepts);
    expressions::inspect(graph, errors, warnings, programs);
    if strictness.node_references {
        references::inspect(graph, errors);
    }
    topology::inspect(graph, errors, warnings);
    if !errors.is_empty() {
        return Err(std::mem::take(errors));
    }
    Ok(())
}

fn checked_digest(graph: &Graph) -> Result<[u8; 32], Vec<Issue>> {
    match crate::graph::fingerprint(graph) {
        Ok(digest) => {
            assert_eq!(digest.len(), 32);
            Ok(digest)
        }
        Err(_) => Err(vec![Issue::new("DigestFailure", None)]),
    }
}

fn build_checked_graph(
    graph: Graph,
    warnings: Vec<Issue>,
    programs: BTreeMap<String, Program>,
    digest: [u8; 32],
) -> CheckedGraph {
    CheckedGraph {
        graph,
        digest,
        warnings,
        programs,
    }
}

fn check_graph_core(
    graph: Graph,
    accepts: fn(&crate::graph::Node) -> bool,
    strictness: Strictness,
) -> Result<CheckedGraph, Vec<Issue>> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    inspect_identity_and_routing(&graph, &mut errors, &mut warnings)?;
    let mut programs = BTreeMap::new();
    inspect_remaining_stages(
        &graph,
        &mut errors,
        &mut warnings,
        &mut programs,
        accepts,
        strictness,
    )?;
    if !errors.is_empty() {
        return Err(errors);
    }
    let digest = checked_digest(&graph)?;
    Ok(build_checked_graph(graph, warnings, programs, digest))
}

fn check_graph(
    graph: Graph,
    accepts: fn(&crate::graph::Node) -> bool,
    strictness: Strictness,
) -> Result<CheckedGraph, Vec<Issue>> {
    let graph = check_graph_bounded(graph)?;
    check_graph_core(graph, accepts, strictness)
}
