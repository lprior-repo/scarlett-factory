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
        Command::Resolve {
            firing: id, groups, ..
        } if *id == firing => Some(groups),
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
            params: Default::default(),
            env: Default::default(),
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
        let stop = if kill {
            Event::Kill(group)
        } else {
            Event::Cancel(group)
        };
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
fn expansion_preserves_the_other_producers_issued_fallthrough_rule() {
    let mut a = Node::new("a");
    let mut b = Node::new("b");
    let mut target = fan("jobs", 2);
    target.join = scarlett_flow::graph::Join::Any;
    let mut miss = Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(3));
    miss.when = Some("false".into());
    let mut fallthrough = Group::first(vec![miss.id]);
    fallthrough.fallthrough_error = true;
    a.groups = vec![Group::first(vec![EdgeId::new(0)])];
    b.groups = vec![Group::first(vec![EdgeId::new(1)]), fallthrough];
    let (state, initial) = expand(
        Graph {
            params: Default::default(),
            env: Default::default(),
            nodes: vec![a, b, target, Node::new("other")],
            edges: vec![
                Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2)),
                Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
                miss,
            ],
            entries: vec![NodeId::new(0), NodeId::new(1)],
            ..Graph::default()
        },
        None,
    );
    let entries = admissions(&initial);
    let state = run(state, entries[0], NodeId::new(0));
    let state = run(state, entries[1], NodeId::new(1));
    let (state, _) = turn(
        state,
        Event::Finished {
            firing: entries[1],
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(null)),
        },
    );
    let (state, out) = finish_and_route(state, entries[0], None);
    assert_eq!(copies(&out).len(), 2);
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: entries[1],
            attempt: 1,
            choices: vec![
                Choice {
                    group: 0,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                Choice {
                    group: 1,
                    edge: None,
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
        out,
    );
    assert_eq!(state.errors(), &[ErrorKind::Fallthrough]);
    assert!(
        !out.records
            .iter()
            .any(|r| matches!(r, Record::Emitted { .. }))
    );
}

#[test]
fn appended_fan_does_not_expand_to_the_enclosing_workflow_finish() {
    let mut producer = Node::new("plan");
    producer.splice = Permission::Append;
    producer.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![producer, Node::new("finish")],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
        ..Graph::default()
    };
    let (state, out) = expand(graph, None);
    let plan = admissions(&out)[0];
    let addition = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![fan("review", 2)],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    };
    let (state, expanded) = finish_and_route(
        run(state, plan, NodeId::new(0)),
        plan,
        Some(Splice {
            mode: Permission::Append,
            pieces: vec![addition],
        }),
    );
    let entries = admissions(&expanded);
    assert_eq!(entries.len(), 2);
    let (state, out) = finish_and_route(
        run(state, entries[1], copies(&expanded)[1][0]),
        entries[1],
        None,
    );
    assert!(admissions(&out).is_empty());
    let (state, out) = finish_and_route(
        run(state, entries[0], copies(&expanded)[0][0]),
        entries[0],
        None,
    );
    let finish = admissions(&out)[0];
    let (state, _) = finish_and_route(run(state, finish, NodeId::new(1)), finish, None);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
}

#[test]
fn appended_child_failure_triggers_the_enclosing_fans_fail_fast() {
    let mut parent = fan("plan", 2);
    parent.fanout.as_mut().unwrap().fail_fast = true;
    parent.splice = Permission::Append;
    let (state, out) = expand(
        Graph {
            params: Default::default(),
            env: Default::default(),
            nodes: vec![parent],
            entries: vec![NodeId::new(0)],
            ..Graph::default()
        },
        None,
    );
    let entries = admissions(&out);
    let state = run(state, entries[0], copies(&out)[0][0]);
    let state = run(state, entries[1], copies(&out)[1][0]);
    let addition = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("review")],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    };
    let (state, out) = finish_and_route(
        state,
        entries[0],
        Some(Splice {
            mode: Permission::Append,
            pieces: vec![addition],
        }),
    );
    let review = admissions(&out)[0];
    let state = run(state, review, NodeId::new(3));
    let (_, out) = turn(
        state,
        Event::Finished {
            firing: review,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!(null)),
        },
    );
    assert!(out.records.contains(&Record::FailFast(NodeId::new(0))));
    assert!(out.commands.contains(&Command::Control {
        firing: entries[1],
        control: Control::Cancel
    }));
}

#[test]
fn single_slot_waits_for_the_last_copy_of_an_appended_fan() {
    let mut producer = fan("producer", 1);
    producer.splice = Permission::Append;
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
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
            params: Default::default(),
            env: Default::default(),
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
