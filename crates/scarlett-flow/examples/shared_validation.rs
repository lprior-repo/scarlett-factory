use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId, Scope, ScopeId};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::process::ExitCode;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    family: String,
    kind: String,
    input: Input,
    expected: Expected,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    nodes: Vec<String>,
    edges: Vec<[String; 2]>,
    entries: Vec<String>,
    node_scopes: Vec<u32>,
    scope_count: u32,
    routing: BTreeMap<String, String>,
    join_all: Vec<String>,
    budget: Option<serde_json::Value>,
    restart_limit: Option<u32>,
    expansion: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    status: String,
    errors: Vec<String>,
    warnings: Vec<String>,
}

struct Outcome {
    status: &'static str,
    errors: Vec<String>,
    warnings: Vec<String>,
}

fn graph_from(input: Input) -> Result<Graph, String> {
    if input.scope_count == 0 {
        return Err("scope_count must be positive".to_owned());
    }
    if input.node_scopes.len() != input.nodes.len() {
        return Err("node_scopes length does not match nodes".to_owned());
    }
    if input.nodes.iter().any(|name| name.is_empty()) {
        return Err("empty node name is unsupported".to_owned());
    }
    let mut graph = Graph::default();
    graph.scopes = (0..input.scope_count)
        .map(|index| Scope {
            name: if index == 0 {
                "root".to_owned()
            } else {
                format!("scope-{index}")
            },
            parent: (index != 0).then_some(ScopeId::new(0)),
        })
        .collect();
    let mut ids = BTreeMap::new();
    for (index, name) in input.nodes.iter().enumerate() {
        if ids
            .insert(name.to_owned(), NodeId::new(index as u32))
            .is_some()
        {
            return Err(format!("duplicate node name {name}"));
        }
        let scope = input.node_scopes[index];
        if scope >= input.scope_count {
            return Err(format!("node {name} has unknown scope {scope}"));
        }
        let mut node = Node::new(name.to_owned());
        node.scope = ScopeId::new(scope);
        graph.nodes.push(node);
    }
    let mut outgoing = vec![Vec::new(); graph.nodes.len()];
    for (index, pair) in input.edges.iter().enumerate() {
        let from = ids
            .get(&pair[0])
            .copied()
            .ok_or_else(|| format!("unknown edge source {}", pair[0]))?;
        let to = ids
            .get(&pair[1])
            .copied()
            .ok_or_else(|| format!("unknown edge target {}", pair[1]))?;
        graph
            .edges
            .push(Edge::new(EdgeId::new(index as u32), from, to));
        outgoing[from.as_usize()].push(EdgeId::new(index as u32));
    }
    for name in &input.entries {
        let id = ids
            .get(name)
            .copied()
            .ok_or_else(|| format!("unknown entry {name}"))?;
        graph.entries.push(id);
    }
    let joins: BTreeSet<_> = input.join_all.into_iter().collect();
    for name in input.routing.keys() {
        if !ids.contains_key(name) {
            return Err(format!("routing references unknown node {name}"));
        }
    }
    for (index, node) in graph.nodes.iter_mut().enumerate() {
        if joins.contains(&node.name) {
            node.join = Join::All;
        }
        match input.routing.get(&node.name).map(String::as_str) {
            None if !outgoing[index].is_empty() => {
                return Err(format!("missing routing for node {}", node.name));
            }
            None => {}
            Some("fan_out") => {
                for edge in &outgoing[index] {
                    node.groups.push(Group::first(vec![*edge]));
                }
            }
            Some(value) => return Err(format!("unsupported routing value {value}")),
        }
    }
    if input.budget.is_some() || input.restart_limit.is_some() || input.expansion {
        return Err(
            "budget, restart_limit, and expansion are unsupported validation inputs".to_owned(),
        );
    }
    Ok(graph)
}

fn outcome(graph: Graph) -> Outcome {
    match check(graph) {
        Ok(checked) => Outcome {
            status: "success",
            errors: Vec::new(),
            warnings: checked
                .warnings()
                .iter()
                .map(|issue| issue.code.to_owned())
                .collect(),
        },
        Err(issues) => Outcome {
            status: "error",
            errors: issues.iter().map(|issue| issue.code.to_owned()).collect(),
            warnings: Vec::new(),
        },
    }
}

fn run(path: &str) -> io::Result<bool> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut total = 0usize;
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut excluded = BTreeMap::<String, usize>::new();
    for (line_number, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        total += 1;
        let case: Case = serde_json::from_str(&line).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("line {}: {error}", line_number + 1),
            )
        })?;
        if case.kind != "validation"
            || !matches!(
                case.family.as_str(),
                "connected" | "duplicate-entry" | "unreachable"
            )
        {
            *excluded.entry(case.family.to_owned()).or_default() += 1;
            println!(
                "{}",
                serde_json::json!({"id": case.id, "excluded": true, "reason": "unsupported case"})
            );
            continue;
        }
        let graph = match graph_from(case.input) {
            Ok(graph) => graph,
            Err(error) => {
                failed += 1;
                println!(
                    "{}",
                    serde_json::json!({
                        "id": case.id,
                        "status": "harness_error",
                        "errors": [error],
                        "warnings": [],
                        "matched": false
                    })
                );
                continue;
            }
        };
        let actual = outcome(graph);
        let Expected {
            status: expected_status,
            errors: expected_errors,
            warnings: expected_warnings,
        } = case.expected;
        let ok = actual.status == expected_status
            && actual.errors == expected_errors
            && actual.warnings == expected_warnings;
        if ok {
            passed += 1;
        } else {
            failed += 1;
        }
        println!(
            "{}",
            serde_json::json!({
                "id": case.id,
                "status": actual.status,
                "errors": actual.errors,
                "warnings": actual.warnings,
                "matched": ok
            })
        );
    }
    println!(
        "{}",
        serde_json::json!({"summary": {"total": total, "passed": passed, "failed": failed, "excluded": excluded}})
    );
    Ok(failed == 0 && excluded.is_empty())
}

fn main() -> ExitCode {
    let mut args = env::args();
    let _program = args.next();
    let Some(path) = args.next() else {
        eprintln!("usage: shared_validation <validation.jsonl>");
        return ExitCode::from(2);
    };
    if args.next().is_some() {
        eprintln!("usage: shared_validation <validation.jsonl>");
        return ExitCode::from(2);
    }
    match run(&path) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
