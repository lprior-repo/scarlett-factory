use scarlett_flow::engine::{
    Admission, Choice, Command, Event, Out, Outcome, Rules, Status, apply, start,
};
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId, Permission};
use scarlett_flow::splice::Splice;
use scarlett_flow::{State, check};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::rc::Rc;

type Step = fn(&str) -> (Value, Option<Splice>);

struct Finished {
    state: State,
    configs: Vec<(String, Value)>,
}

impl Finished {
    fn of(&self, name: &str) -> Vec<Value> {
        self.configs
            .iter()
            .filter(|(node, _)| node.starts_with(name))
            .map(|(_, config)| config["v"].clone())
            .collect()
    }
}

fn plain(_: &str) -> (Value, Option<Splice>) {
    (Value::Null, None)
}

fn drive(graph: Graph, begin: Event, step: Step) -> Finished {
    let checked = check(graph).unwrap_or_else(|issues| panic!("graph rejected: {issues:?}"));
    let mut state = start(checked);
    let mut out = Out::default();
    let mut configs = Vec::new();
    (state, out) = apply(state, begin, out);
    let mut queue: VecDeque<Command> = std::mem::take(&mut out.commands).into();
    while let Some(command) = queue.pop_front() {
        let events = match command {
            Command::Admit { firing, attempt } => vec![Event::Admitted {
                firing,
                attempt,
                decision: Admission::Admit,
            }],
            Command::Start {
                firing,
                node,
                attempt,
                config,
                ..
            } => {
                let name = state.live().graph().nodes[node.as_usize()].name.clone();
                let (output, splice) = step(&name);
                configs.push((name, config.as_ref().clone()));
                let mut outcome = Outcome::new(Status::Success, output);
                outcome.splice = splice;
                vec![
                    Event::StepStarted { firing, attempt },
                    Event::Finished {
                        firing,
                        attempt,
                        outcome,
                    },
                ]
            }
            Command::Resolve {
                firing,
                attempt,
                groups,
                ..
            } => {
                let choices = groups
                    .iter()
                    .map(|proposal| Choice {
                        group: proposal.group,
                        edge: proposal.candidates.first().map(|candidate| candidate.edge),
                        draw: None,
                        reason: None,
                        blocked: false,
                    })
                    .collect();
                vec![Event::Routed {
                    firing,
                    attempt,
                    choices,
                }]
            }
            _ => Vec::new(),
        };
        for event in events {
            (state, out) = apply(state, event, out);
            queue.extend(std::mem::take(&mut out.commands));
        }
    }
    Finished { state, configs }
}

fn newest(context: Value) -> Event {
    Event::started(Rules::newest(), Rc::new(context), None, 0, 32)
}

fn original(context: Value) -> Event {
    Event::Started {
        context: Rc::new(context),
        entry: None,
        execution: 0,
        max_executions: 32,
    }
}

fn reader(name: &str) -> Node {
    let mut node = Node::new(name);
    node.config = Rc::new(json!({"v": "${{ input }}"}));
    node
}

fn link(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn next(node: &mut Node, edge: u32) {
    node.groups.push(Group::first(vec![EdgeId::new(edge)]));
}

fn context() -> Value {
    json!({"input": "RUNCTX", "params": {"items": [1, 2]}})
}

fn chain_graph() -> Graph {
    let mut a = Node::new("a");
    next(&mut a, 0);
    let mut b = reader("b");
    next(&mut b, 1);
    Graph {
        nodes: vec![a, b, Node::new("finish")],
        edges: vec![link(0, 0, 1), link(1, 1, 2)],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
        ..Graph::default()
    }
}

fn fan(name: &str) -> Node {
    let mut node = reader(name);
    node.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        max_parallel: 2,
        ..Fanout::default()
    });
    node
}

#[test]
fn a_plain_step_after_a_null_output_reads_null() {
    let run = drive(chain_graph(), newest(context()), plain);
    assert!(run.state.errors().is_empty());
    assert_eq!(run.of("b"), vec![Value::Null]);
}

#[test]
fn the_original_rules_still_substitute_the_run_input_for_a_null_output() {
    let run = drive(chain_graph(), original(context()), plain);
    assert_eq!(run.of("b"), vec![json!("RUNCTX")]);
}

#[test]
fn the_run_entry_reads_the_run_input() {
    let run = drive(chain_graph(), newest(context()), plain);
    assert_eq!(run.of("a"), vec![Value::Null]);
    let mut entry = chain_graph();
    entry.nodes[0] = reader("a");
    next(&mut entry.nodes[0], 0);
    let run = drive(entry, newest(context()), plain);
    assert_eq!(run.of("a"), vec![json!("RUNCTX")]);
}

fn fan_graph(entry_is_fan: bool) -> Graph {
    let mut a = Node::new("a");
    next(&mut a, 0);
    let mut f = fan("f");
    next(&mut f, 1);
    let mut body = reader("body");
    next(&mut body, 2);
    if entry_is_fan {
        Graph {
            nodes: vec![f, body, Node::new("finish")],
            edges: vec![link(1, 0, 1), link(2, 1, 2)],
            entries: vec![NodeId::new(0)],
            finish: Some(NodeId::new(2)),
            ..Graph::default()
        }
    } else {
        Graph {
            nodes: vec![a, f, body, Node::new("finish")],
            edges: vec![link(0, 0, 1), link(1, 1, 2), link(2, 2, 3)],
            entries: vec![NodeId::new(0)],
            finish: Some(NodeId::new(3)),
            ..Graph::default()
        }
    }
}

fn renumbered(mut graph: Graph) -> Graph {
    for (index, edge) in graph.edges.iter_mut().enumerate() {
        edge.id = EdgeId::new(u32::try_from(index).unwrap_or(0));
    }
    for node in &mut graph.nodes {
        for group in &mut node.groups {
            for tier in &mut group.tiers {
                for id in &mut tier.edges {
                    *id = EdgeId::new(id.get().saturating_sub(1));
                }
            }
        }
    }
    graph
}

#[test]
fn a_fan_out_copy_inherits_a_null_input_from_the_fan() {
    let run = drive(fan_graph(false), newest(context()), plain);
    assert!(run.state.errors().is_empty(), "{:?}", run.state.errors());
    assert_eq!(run.of("body"), vec![Value::Null, Value::Null]);
}

#[test]
fn a_fan_out_copy_keeps_the_original_rules_run_input_substitution() {
    let run = drive(fan_graph(false), original(context()), plain);
    assert_eq!(run.of("body"), vec![json!("RUNCTX"), json!("RUNCTX")]);
}

#[test]
fn a_fan_that_is_the_run_entry_passes_the_run_input_to_its_copies() {
    let run = drive(renumbered(fan_graph(true)), newest(context()), plain);
    assert!(run.state.errors().is_empty(), "{:?}", run.state.errors());
    assert_eq!(run.of("f#"), vec![json!("RUNCTX"), json!("RUNCTX")]);
}

fn splice_step(name: &str) -> (Value, Option<Splice>) {
    if name != "plan" {
        return (Value::Null, None);
    }
    let addition = Graph {
        nodes: vec![reader("spliced")],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    };
    (
        Value::Null,
        Some(Splice {
            mode: Permission::Append,
            pieces: vec![addition],
        }),
    )
}

fn splice_graph() -> Graph {
    let mut plan = Node::new("plan");
    plan.splice = Permission::Append;
    next(&mut plan, 0);
    Graph {
        nodes: vec![plan, Node::new("finish")],
        edges: vec![link(0, 0, 1)],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
        ..Graph::default()
    }
}

#[test]
fn a_spliced_node_never_falls_back_to_the_run_input() {
    let run = drive(splice_graph(), newest(context()), splice_step);
    assert!(run.state.errors().is_empty(), "{:?}", run.state.errors());
    assert_eq!(run.of("splice"), vec![Value::Null]);
}

#[test]
fn a_spliced_node_keeps_the_original_rules_run_input_substitution() {
    let run = drive(splice_graph(), original(context()), splice_step);
    assert_eq!(run.of("splice"), vec![json!("RUNCTX")]);
}

#[test]
fn a_loop_back_to_the_entry_node_reads_the_looping_outputs_null() {
    let mut a = reader("a");
    a.max_firings = 2;
    a.join = Join::Any;
    next(&mut a, 0);
    let mut b = Node::new("b");
    next(&mut b, 1);
    let mut back = link(1, 1, 0);
    back.back = true;
    let graph = Graph {
        nodes: vec![a, b],
        edges: vec![link(0, 0, 1), back],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    };
    let run = drive(graph, newest(context()), plain);
    assert_eq!(run.of("a"), vec![json!("RUNCTX"), Value::Null]);
}

#[test]
fn a_join_reads_its_first_token_and_keeps_null() {
    let mut a = Node::new("a");
    next(&mut a, 0);
    let mut c = Node::new("c");
    next(&mut c, 1);
    let mut join = reader("join");
    join.config = Rc::new(json!({"v": "${{ input }}", "all": "${{ inputs }}"}));
    let graph = Graph {
        nodes: vec![a, c, join],
        edges: vec![link(0, 0, 2), link(1, 1, 2)],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        ..Graph::default()
    };
    fn mixed(name: &str) -> (Value, Option<Splice>) {
        (if name == "c" { json!("X") } else { Value::Null }, None)
    }
    let run = drive(graph, newest(context()), mixed);
    assert_eq!(run.of("join"), vec![Value::Null]);
    assert_eq!(
        run.configs.last().map(|(_, config)| config["all"].clone()),
        Some(json!([null, "X"]))
    );
}

#[test]
fn a_child_run_starts_with_its_own_input_and_keeps_null_afterwards() {
    let run = drive(chain_graph(), newest(json!({"input": "CHILD"})), plain);
    assert_eq!(run.of("b"), vec![Value::Null]);
    let mut entry = chain_graph();
    entry.nodes[0] = reader("a");
    next(&mut entry.nodes[0], 0);
    let run = drive(entry, newest(json!({"input": "CHILD"})), plain);
    assert_eq!(run.of("a"), vec![json!("CHILD")]);
}

#[test]
fn a_restart_keeps_the_rules_its_run_began_with() {
    let original_state = drive(chain_graph(), original(context()), plain).state;
    let restart = Event::started(original_state.rules(), Rc::new(context()), None, 1, 32);
    assert!(matches!(restart, Event::Started { .. }));
    let newest_state = drive(chain_graph(), newest(context()), plain).state;
    let restart = Event::started(newest_state.rules(), Rc::new(context()), None, 1, 32);
    assert!(matches!(restart, Event::StartedUnder { .. }));
}
