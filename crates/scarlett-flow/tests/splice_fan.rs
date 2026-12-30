use std::rc::Rc;

use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Node, NodeId, Permission};
use scarlett_flow::ids::FiringId;
use scarlett_flow::splice::Splice;
use serde_json::json;

fn fan(name: &str, max_parallel: u32) -> Node {
    let mut node = Node::new(name);
    node.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        max_parallel,
        ..Fanout::default()
    });
    node
}

fn turn(state: State, event: Event) -> (State, Out) {
    let (state, out) = apply(state, event, Out::default());
    assert!(state.errors().is_empty(), "{:?}", out.records);
    (state, out)
}

fn expand(graph: Graph, stop: Option<Event>) -> (State, Out) {
    let (mut state, _) = turn(
        start(check(graph).expect("valid fan region")),
        Event::Started {
            context: Rc::new(json!({"params": {"items": [1, 2]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    if let Some(event) = stop {
        (state, _) = turn(state, event);
    }
    turn(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    )
}

fn copies(out: &Out) -> &[Vec<NodeId>] {
    out.records
        .iter()
        .find_map(|record| match record {
            Record::Expanded { copies, .. } => Some(copies.as_slice()),
            _ => None,
        })
        .expect("fan expanded")
}

fn admissions(out: &Out) -> Vec<FiringId> {
    out.commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit { firing, .. } => *firing,
            _ => None,
        })
        .collect()
}

fn run(state: State, firing: FiringId, expected: NodeId) -> State {
    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command,
        Command::Start { firing: id, node, .. } if *id == firing && *node == expected
    )));
    turn(state, Event::StepStarted { firing, attempt: 1 }).0
}

fn finish_and_route(state: State, firing: FiringId, splice: Option<Splice>) -> (State, Out) {
    let mut outcome = Outcome::new(Status::Success, json!(null));
    outcome.splice = splice;
    let (state, out) = turn(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
    );
    assert!(admissions(&out).is_empty());
    let groups = out.commands.iter().find_map(|command| match command {
        Command::Resolve { firing: id, groups, .. } if *id == firing => Some(groups),
        _ => None,
    });
    let choices = groups
        .expect("step ready to route")
        .iter()
        .map(|proposal| Choice {
            group: proposal.group,
            edge: Some(proposal.candidates[0].edge),
            draw: None,
            reason: None,
            blocked: false,
        })
        .collect();
    turn(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices,
        },
    )
}

#[test]
fn group_stop_before_expansion_follows_the_inner_template_in_every_copy() {
    for kill in [false, true] {
        let mut inner = Node::new("body#7");
        inner.cancel_group = Some("inner".to_owned());
        inner.run_on_cancel = kill;
        inner.groups = vec![Group::first(vec![EdgeId::new(1)])];
        let mut entry = fan("entry", 2);
        entry.groups = vec![Group::first(vec![EdgeId::new(0)])];
        let graph = Graph {
            nodes: vec![inner, entry, Node::new("exit")],
            entries: vec![NodeId::new(1)],
            edges: vec![
                Edge::new(EdgeId::new(0), NodeId::new(1), NodeId::new(0)),
                Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
            ],
            finish: Some(NodeId::new(2)),
            ..Graph::default()
        };
        let group = Target::Group("inner".to_owned());
        let stop = if kill { Event::Kill(group) } else { Event::Cancel(group) };
        let (mut state, expanded) = expand(graph, Some(stop));
        let entries = admissions(&expanded);
        assert_eq!(entries.len(), 2);
        assert_eq!(copies(&expanded).len(), 2);
        for (firing, copy) in entries.into_iter().zip(copies(&expanded)) {
            let running = run(state, firing, copy[0]);
            let (next, out) = finish_and_route(running, firing, None);
            assert!(out.records.iter().any(|record| matches!(record,
                Record::Emitted { to, .. } if *to == copy[1]
            )));
            assert!(admissions(&out).is_empty());
            assert_eq!(
                next.result(copy[1]).map(|result| result.status),
                (!kill).then_some(Status::Cancelled)
            );
            state = next;
        }
    }
}

#[test]
fn single_slot_waits_for_the_last_copy_of_an_appended_fan() {
    let mut producer = fan("producer", 1);
    producer.splice = Permission::Append;
    let graph = Graph {
        nodes: vec![producer],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    };
    let (state, outer) = expand(graph, None);
    let [first] = admissions(&outer)[..] else {
        panic!("only the first producer should be admitted");
    };
    let state = run(state, first, copies(&outer)[0][0]);
    let splice = Splice {
        mode: Permission::Append,
        pieces: vec![Graph {
            nodes: vec![fan("child", 2)],
            entries: vec![NodeId::new(0)],
            ..Graph::default()
        }],
    };
    let (state, children) = finish_and_route(state, first, Some(splice));
    let [left, right] = admissions(&children)[..] else {
        panic!("only the two added children should be admitted");
    };
    let state = run(state, left, copies(&children)[0][0]);
    let state = run(state, right, copies(&children)[1][0]);
    let (state, partial) = finish_and_route(state, left, None);
    assert!(admissions(&partial).is_empty());
    let (state, settled) = finish_and_route(state, right, None);
    let [second] = admissions(&settled)[..] else {
        panic!("the second producer should now be admitted");
    };
    let state = run(state, second, copies(&outer)[1][0]);
    let (state, _) = finish_and_route(state, second, None);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
}
