use scarlett_flow::check;
use scarlett_flow::engine::{self, Admission, Choice, Command, Event, Outcome, Status, Token};
use scarlett_flow::graph::{Edge, Graph, Group, Node, NodeId};
use scarlett_flow::ids::{EdgeId, FiringId, ScopeId};
use serde_json::{Value, json};
use std::rc::Rc;

type TestResult = Result<(), String>;

fn graph(config: Value) -> Graph {
    let mut graph = Graph::default();
    graph.nodes = vec![
        Node::new("root"),
        Node::new("left"),
        Node::new("right"),
        Node::new("join"),
    ];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(3)),
        Edge::new(EdgeId::new(2), NodeId::new(0), NodeId::new(2)),
        Edge::new(EdgeId::new(3), NodeId::new(2), NodeId::new(3)),
    ];
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(2)]),
    ];
    graph.nodes[1].groups = vec![Group::first(vec![EdgeId::new(1)])];
    graph.nodes[2].groups = vec![Group::first(vec![EdgeId::new(3)])];
    graph.nodes[3].config = Rc::new(config);
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(3));
    graph
}

fn fixture(config: Value) -> Result<engine::State, String> {
    let checked = check(graph(config))
        .map_err(|issues| format!("parallel kv graph was rejected: {issues:?}"))?;
    Ok(engine::start(checked))
}

fn kv_outcome(value: Value) -> Outcome {
    let mut outcome = Outcome::new(Status::Success, value.to_owned());
    outcome.kv.insert("shared".to_owned(), value);
    outcome
}

fn start(state: engine::State, out: engine::Out) -> (engine::State, engine::Out) {
    engine::apply(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        out,
    )
}

fn admit(
    state: engine::State,
    out: engine::Out,
    id: FiringId,
    attempt: u32,
) -> (engine::State, engine::Out) {
    engine::apply(
        state,
        Event::Admitted {
            firing: Some(id),
            attempt,
            decision: Admission::Admit,
        },
        out,
    )
}

fn run_branch(
    state: engine::State,
    out: engine::Out,
    id: FiringId,
    edge: EdgeId,
    kv_value: Value,
) -> (engine::State, engine::Out) {
    let (state, out) = admit(state, out, id, 1);
    let (state, out) = engine::apply(
        state,
        Event::StepStarted {
            firing: id,
            attempt: 1,
        },
        out,
    );
    let (state, out) = engine::apply(
        state,
        Event::Finished {
            firing: id,
            attempt: 1,
            outcome: kv_outcome(kv_value),
        },
        out,
    );
    engine::apply(
        state,
        Event::Routed {
            firing: id,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(edge),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        out,
    )
}

fn fan_root(state: engine::State, out: engine::Out) -> (engine::State, engine::Out) {
    let (state, out) = start(state, out);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, out) = engine::apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1
        }]
    );
    let (state, out) = admit(state, out, FiringId::new(1), 1);
    let (state, out) = engine::apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    let (state, out) = engine::apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(null)),
        },
        out,
    );
    engine::apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![
                Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                Choice {
                    group: 1,
                    edge: Some(EdgeId::new(2)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
        out,
    )
}

fn join_start_config(
    state: engine::State,
    out: engine::Out,
) -> Result<(engine::State, Rc<Value>), String> {
    let (state, out) = admit(state, out, FiringId::new(4), 1);
    let starts: Vec<&Command> = out
        .commands
        .iter()
        .filter(|command| matches!(command, Command::Start { .. }))
        .collect();
    let start = starts
        .first()
        .copied()
        .ok_or_else(|| "join Start was not issued".to_owned())?;
    let Command::Start {
        firing,
        node,
        attempt,
        generation,
        scope,
        inputs,
        config,
        ..
    } = start
    else {
        return Err("join Start was not issued".to_owned());
    };
    assert_eq!(*firing, FiringId::new(4));
    assert_eq!(*node, NodeId::new(3));
    assert_eq!(*attempt, 1);
    assert_eq!(*generation, 0);
    assert_eq!(*scope, ScopeId::new(0));
    assert_eq!(
        inputs,
        &vec![
            Token {
                edge: EdgeId::new(1),
                from: FiringId::new(2),
                generation: 0,
                payload: Rc::new(json!("left"))
            },
            Token {
                edge: EdgeId::new(3),
                from: FiringId::new(3),
                generation: 0,
                payload: Rc::new(json!("right"))
            },
        ]
    );
    Ok((state, Rc::clone(config)))
}

#[test]
fn downstream_config_sees_the_last_parallel_write_in_completion_order() -> TestResult {
    let (state, out) = fan_root(
        fixture(json!({"value": "${{ kv.shared }}"}))?,
        engine::Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1
            },
            Command::Admit {
                firing: Some(FiringId::new(3)),
                attempt: 1
            },
        ]
    );
    let (state, out) = run_branch(state, out, FiringId::new(3), EdgeId::new(3), json!("right"));
    assert!(out.commands.is_empty());
    let (state, out) = run_branch(state, out, FiringId::new(2), EdgeId::new(1), json!("left"));
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(4)),
            attempt: 1
        }]
    );
    let (state, config) = join_start_config(state, out)?;
    assert_eq!(&*config, &json!({"value": "left"}));
    assert_eq!(state.kv().get("shared"), Some(&json!("left")));
    Ok(())
}

#[test]
fn nested_interpolations_render_the_same_last_write_in_every_position() -> TestResult {
    let config = json!({
        "outer": {
            "message": "before ${{ kv.shared }} / ${{ kv.shared }} after",
            "again": ["${{ kv.shared }}", "${{ kv.shared }}"],
        }
    });
    let (state, out) = fan_root(fixture(config)?, engine::Out::default());
    let (state, out) = run_branch(state, out, FiringId::new(2), EdgeId::new(1), json!("left"));
    assert!(out.commands.is_empty());
    let (state, out) = run_branch(state, out, FiringId::new(3), EdgeId::new(3), json!("right"));
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(4)),
            attempt: 1
        }]
    );
    let (_state, rendered) = join_start_config(state, out)?;
    assert_eq!(
        &*rendered,
        &json!({
            "outer": {
                "message": "before right / right after",
                "again": ["right", "right"],
            }
        })
    );
    Ok(())
}

#[test]
fn empty_downstream_config_is_preserved_after_parallel_writes() -> TestResult {
    let (state, out) = fan_root(fixture(json!({}))?, engine::Out::default());
    let (state, out) = run_branch(state, out, FiringId::new(2), EdgeId::new(1), json!("left"));
    assert!(out.commands.is_empty());
    let (state, out) = run_branch(state, out, FiringId::new(3), EdgeId::new(3), json!("right"));
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(4)),
            attempt: 1
        }]
    );
    let (_state, rendered) = join_start_config(state, out)?;
    assert_eq!(&*rendered, &json!({}));
    Ok(())
}
