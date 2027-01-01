use scarlett_flow::graph::{Graph, Node, Permission, Retry, Rule};

use super::{SourceDiagnostic, checked_definition, invalid};

const MAX_CALCULATION_NODES: usize = 128;
const MAX_CALCULATION_EDGES: usize = 512;

pub struct PreparedCalculation {
    pub(super) source: String,
    pub(super) graph: Vec<u8>,
    pub(super) input: String,
}

impl PreparedCalculation {
    pub fn prepare(source: String) -> Result<Self, sqlx::Error> {
        Self::prepare_with_diagnostics(source).map_err(|error| invalid(error.definition_message()))
    }

    pub fn prepare_with_diagnostics(source: String) -> Result<Self, SourceDiagnostic> {
        let checked = checked_definition(&source)?;
        validate_graph(checked.graph())?;
        let (graph, input) = super::encode_start(checked, serde_json::json!({}))
            .map_err(|_| SourceDiagnostic::new("invalid or oversized calculation graph"))?;
        Ok(Self {
            source,
            graph,
            input,
        })
    }
}

fn validate_graph(graph: &Graph) -> Result<(), SourceDiagnostic> {
    if graph.nodes.is_empty() || graph.nodes.len() > MAX_CALCULATION_NODES {
        return Err(SourceDiagnostic::new("calculation requires 1 to 128 nodes"));
    }
    if graph.edges.len() > MAX_CALCULATION_EDGES {
        return Err(SourceDiagnostic::new(
            "calculation permits at most 512 edges",
        ));
    }
    if graph.nodes.iter().any(|node| !pure_node(node)) {
        return Err(SourceDiagnostic::new(
            "calculation permits only single-firing noop steps without effects",
        ));
    }
    if graph.finish.is_none() {
        return Err(SourceDiagnostic::new(
            "calculation requires an explicit finish",
        ));
    }
    if !graph.params.is_empty() || !graph.env.is_empty() {
        return Err(SourceDiagnostic::new(
            "calculation cannot use params or env defaults",
        ));
    }
    let [scope] = graph.scopes.as_slice() else {
        return Err(SourceDiagnostic::new(
            "calculation requires exactly one scope",
        ));
    };
    if scope.name != "root" || scope.parent.is_some() {
        return Err(SourceDiagnostic::new(
            "calculation requires the default scope",
        ));
    }
    if graph
        .edges
        .iter()
        .any(|edge| edge.back || edge.restart || edge.weight != 0 || edge.rank.is_some())
    {
        return Err(SourceDiagnostic::new(
            "calculation cannot loop, restart, or use weighted routing",
        ));
    }
    Ok(())
}

fn pure_node(node: &Node) -> bool {
    node.kind == "noop"
        && node.scope.get() == 0
        && node.max_firings == 1
        && node.timeout_ms.is_none()
        && node.retry == Retry::default()
        && node.splice == Permission::Deny
        && node.fanout.is_none()
        && !node.run_on_cancel
        && !node.tolerates_failure
        && !node.fresh_workspace
        && node.cancel_group.is_none()
        && node.groups.iter().all(|group| {
            !group.fallthrough_error && group.tiers.iter().all(|tier| tier.rule == Rule::First)
        })
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_CALCULATION_EDGES, MAX_CALCULATION_NODES, PreparedCalculation, validate_graph,
    };
    use scarlett_flow::graph::{Edge, Graph, Group, Node, Permission, Rule, Scope, Tier};
    use scarlett_flow::ids::{EdgeId, NodeId, ScopeId};
    use serde_json::Value;

    #[test]
    fn accepts_calculation_examples() -> Result<(), Box<dyn std::error::Error>> {
        for source in [
            include_str!("../../../../../scarlett-flow/examples/structured.yaml"),
            include_str!("../../../../../scarlett-flow/examples/branching.yaml"),
            include_str!("../../../../../scarlett-flow/examples/parallel.yaml"),
        ] {
            let prepared = PreparedCalculation::prepare(source.to_owned())?;
            assert_eq!(prepared.source, source);
            let graph: Graph = serde_json::from_slice(&prepared.graph)?;
            assert!(graph.finish.is_some());
            assert!(graph.nodes.iter().all(|node| node.kind == "noop"));
            let event: scarlett_flow::Event = serde_json::from_str(&prepared.input)?;
            assert!(matches!(
                event,
                scarlett_flow::Event::Started {
                    execution: 0,
                    entry: None,
                    ..
                }
            ));
        }
        Ok(())
    }

    #[test]
    fn rejects_effectful_yaml() {
        for action in [
            "run: echo forbidden",
            "step: model, config: {prompt: forbidden, input: {}}",
            "step: ask, config: {question: forbidden}",
            "step: publish, config: {branch: forbidden}",
            "step: noop, fresh_workspace: true",
            "step: noop, budget: {max_firings: 2}",
            "step: noop, retry: {attempts: 2}",
            "step: noop, splice: append",
            "step: noop, for_each: {items: '${{ [1, 2] }}'}",
        ] {
            let source = format!("finish: done\nnodes:\n  done: {{{action}}}\n");
            assert!(PreparedCalculation::prepare(source).is_err(), "{action}");
        }
    }

    fn simple() -> Graph {
        Graph {
            nodes: vec![Node::new("done")],
            entries: vec![NodeId::new(0)],
            finish: Some(NodeId::new(0)),
            ..Graph::default()
        }
    }

    #[test]
    fn rejects_graph_defaults_and_missing_finish() {
        let changes: [fn(&mut Graph); 5] = [
            |graph| graph.finish = None,
            |graph| {
                graph.params.insert("x".into(), Value::Bool(true));
            },
            |graph| {
                graph.env.insert("x".into(), Value::Bool(true));
            },
            |graph| {
                graph.scopes.push(Scope {
                    name: "child".into(),
                    parent: Some(ScopeId::new(0)),
                })
            },
            |graph| {
                graph.scopes = vec![Scope {
                    name: "other".into(),
                    parent: None,
                }]
            },
        ];
        assert!(validate_graph(&simple()).is_ok());
        for change in changes {
            let mut graph = simple();
            change(&mut graph);
            assert!(validate_graph(&graph).is_err());
        }
    }

    #[test]
    fn rejects_effects_even_in_prechecked_nodes() {
        let changes: [fn(&mut Node); 10] = [
            |node| node.kind = "workflow".into(),
            |node| node.splice = Permission::Append,
            |node| node.fresh_workspace = true,
            |node| node.max_firings = 2,
            |node| node.retry.attempts = 2,
            |node| node.scope = ScopeId::new(1),
            |node| node.run_on_cancel = true,
            |node| node.tolerates_failure = true,
            |node| node.timeout_ms = Some(1),
            |node| node.cancel_group = Some("other".into()),
        ];
        for change in changes {
            let mut graph = simple();
            let Some(node) = graph.nodes.first_mut() else {
                panic!("fixture node missing");
            };
            change(node);
            assert!(validate_graph(&graph).is_err());
        }
    }

    #[test]
    fn rejects_loop_restart_and_weighted_edges() {
        let changes: [fn(&mut Edge); 4] = [
            |edge| edge.back = true,
            |edge| edge.restart = true,
            |edge| edge.weight = 1,
            |edge| edge.rank = Some("1".into()),
        ];
        for change in changes {
            let mut graph = simple();
            let mut edge = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(0));
            change(&mut edge);
            graph.edges.push(edge);
            assert!(validate_graph(&graph).is_err());
        }
    }

    #[test]
    fn rejects_random_routing_without_edge_weights() {
        let mut graph = simple();
        let Some(node) = graph.nodes.first_mut() else {
            panic!("fixture node missing");
        };
        node.groups.push(Group {
            tiers: vec![Tier {
                rule: Rule::WeightedRandom,
                edges: Vec::new(),
            }],
            fallthrough_error: false,
        });
        assert!(validate_graph(&graph).is_err());
    }

    #[test]
    fn diagnostic_messages_are_static_and_do_not_echo_input() {
        let source = "nodes: {secret_node: {step: model, config: {model: auto, prompt: forbidden}}}\n";
        let error = PreparedCalculation::prepare_with_diagnostics(source.to_owned());
        let message = error.map(|_| ()).err().unwrap().browser_message();
        assert!(message.contains("noop"));
        assert!(!message.contains("secret_node"));
        assert!(!message.contains("forbidden"));
        let error = PreparedCalculation::prepare_with_diagnostics("nodes: [".to_owned());
        let message = error.err().unwrap().browser_message();
        assert!(message.contains("line ") && message.contains(", column "));
        assert!(!message.contains("secret_node"));
    }

    #[test]
    fn validate_graph_reports_specific_static_reasons() {
        let mut graph = simple();
        graph.finish = None;
        assert_eq!(
            validate_graph(&graph).err().unwrap().browser_message(),
            "calculation requires an explicit finish"
        );
        let mut graph = simple();
        graph.scopes.push(Scope {
            name: "child".into(),
            parent: Some(ScopeId::new(0)),
        });
        assert_eq!(
            validate_graph(&graph).err().unwrap().browser_message(),
            "calculation requires exactly one scope"
        );
    }

    #[test]
    fn enforces_node_and_edge_limits() {
        let mut graph = simple();
        graph.nodes = (0..MAX_CALCULATION_NODES)
            .map(|index| Node::new(format!("n{index}")))
            .collect();
        assert!(validate_graph(&graph).is_ok());
        graph.nodes.push(Node::new("over"));
        assert!(validate_graph(&graph).is_err());
        let mut graph = simple();
        graph.edges = (0..MAX_CALCULATION_EDGES)
            .map(|_| Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(0)))
            .collect();
        assert!(validate_graph(&graph).is_ok());
        graph
            .edges
            .push(Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(0)));
        assert!(validate_graph(&graph).is_err());
    }
}
