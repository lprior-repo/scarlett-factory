use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn turn(state: State, event: Event) -> (State, Vec<Command>) {
    let (state, out) = apply(state, event, Out::default());
    assert!(state.errors().is_empty(), "{:?}", state.errors());
    (state, out.commands)
}

fn admit(firing: Option<FiringId>, attempt: u32) -> Event {
    Event::Admitted {
        firing,
        attempt,
        decision: Admission::Admit,
    }
}

fn workflow() -> Result<State, String> {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    source.retry.attempts = 3;
    source.retry.initial_ms = 17;
    source.retry.factor = 3;
    source.retry.max_ms = 100;
    let mut sink = Node::new("sink");
    sink.config = Rc::new(json!({"region": "${{ params.region }}"}));
    let graph = check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, sink],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let state = start(graph);
    assert!(owed(&state).is_empty());
    let (state, commands) = turn(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"region": "east"}})),
            entry: None,
            execution: 1,
            max_executions: 2,
        },
    );
    assert_eq!(owed(&state), commands);
    let (state, commands) = turn(state, admit(None, 0));
    assert_eq!(scarlett_flow::owed(&state), commands);
    assert_eq!(state.attempt(FiringId::new(0)), None);
    assert_eq!(state.attempt(FiringId::new(2)), None);
    Ok(state)
}

#[test]
fn recovery_tracks_acknowledgements_backoff_and_original_payloads() -> Result<(), String> {
    let mut state = workflow()?;
    let scope = ScopeId::new(0);
    let firing = FiringId::new(1);
    for attempt in 1..=3 {
        assert_eq!(state.attempt(firing), Some((NodeId::new(0), attempt)));
        assert!(state.pending_starts().is_empty());
        let (admitted, mut commands) = turn(state, admit(Some(firing), attempt));
        if attempt == 1 {
            assert_eq!(commands.remove(0), Command::Acquire(scope));
        }
        assert_eq!(owed(&admitted), [Command::Acquire(scope)]);
        assert_eq!(admitted.pending_starts(), commands);
        let (running, _) = turn(admitted, Event::StepStarted { firing, attempt });
        assert!(running.pending_starts().is_empty());
        let mut expected = vec![Command::Acquire(scope)];
        expected.extend(commands);
        assert_eq!(owed(&running), expected);
        if attempt == 3 {
            state = running;
            break;
        }
        let (waiting, _) = turn(
            running,
            Event::Finished {
                firing,
                attempt,
                outcome: Outcome::new(Status::Failure, json!(null)),
            },
        );
        assert_eq!(
            owed(&waiting),
            [
                Command::Acquire(scope),
                Command::Retry {
                    firing,
                    attempt,
                    delay_ms: if attempt == 1 { 17 } else { 51 },
                },
            ]
        );
        (state, _) = turn(waiting, Event::Elapsed { firing, attempt });
        assert_eq!(
            owed(&state),
            [
                Command::Acquire(scope),
                Command::Admit {
                    firing: Some(firing),
                    attempt: attempt + 1,
                },
            ]
        );
    }
    let output = json!({"ticket": 37, "tags": ["east", "ready"]});
    let (state, commands) = turn(
        state,
        Event::Finished {
            firing,
            attempt: 3,
            outcome: Outcome::new(Status::Success, output.to_owned()),
        },
    );
    assert!(matches!(
        commands.as_slice(),
        [Command::Resolve { groups, restart_allowed: false, .. }]
            if matches!(groups.as_slice(), [group] if !group.candidates.is_empty())
    ));
    let mut expected = vec![Command::Acquire(scope)];
    expected.extend(commands);
    assert_eq!(owed(&state), expected);
    let (state, _) = turn(
        state,
        Event::Routed {
            firing,
            attempt: 3,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    let sink = FiringId::new(2);
    let (state, _) = turn(state, admit(Some(sink), 1));
    let start = Command::Start {
        firing: sink,
        node: NodeId::new(1),
        attempt: 1,
        generation: 0,
        scope,
        inputs: vec![Token {
            edge: EdgeId::new(0),
            from: firing,
            generation: 0,
            payload: Rc::new(output),
        }],
        config: Rc::new(json!({"region": "east"})),
    };
    assert_eq!(
        state.pending_starts().as_slice(),
        std::slice::from_ref(&start)
    );
    let (state, _) = turn(
        state,
        Event::StepStarted {
            firing: sink,
            attempt: 1,
        },
    );
    assert_eq!(owed(&state), [Command::Acquire(scope), start]);
    let (state, _) = turn(
        state,
        Event::Finished {
            firing: sink,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(null)),
        },
    );
    let (state, _) = turn(
        state,
        Event::Routed {
            firing: sink,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert!(state.finished());
    assert!(owed(&state).is_empty());
    assert!(state.pending_starts().is_empty());
    Ok(())
}

#[test]
fn kill_revokes_unanswered_admission() -> Result<(), String> {
    let (state, _) = turn(workflow()?, Event::Kill(Target::Root));
    assert!(owed(&state).is_empty());
    assert!(state.pending_starts().is_empty());
    Ok(())
}

#[test]
fn cancelled_backoff_retains_only_the_route_even_with_a_late_timer() -> Result<(), String> {
    let firing = FiringId::new(1);
    let (state, _) = turn(workflow()?, admit(Some(firing), 1));
    let (state, _) = turn(state, Event::StepStarted { firing, attempt: 1 });
    let (state, _) = turn(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!(null)),
        },
    );
    let (state, commands) = turn(state, Event::Cancel(Target::Root));
    assert!(matches!(commands.as_slice(), [Command::Resolve { .. }]));
    let mut expected = vec![Command::Acquire(ScopeId::new(0))];
    expected.extend(commands);
    assert_eq!(owed(&state), expected);
    let (state, _) = turn(state, Event::Elapsed { firing, attempt: 1 });
    assert_eq!(owed(&state), expected);
    Ok(())
}

#[test]
fn unique_numeric_scopes_precede_work_in_firing_order() -> Result<(), String> {
    let mut first = Node::new("first");
    first.scope = ScopeId::new(1);
    let mut last = Node::new("last");
    last.scope = ScopeId::new(1);
    let graph = check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![first, Node::new("middle"), last],
        edges: Vec::new(),
        scopes: vec![
            Scope::default(),
            Scope {
                name: "child".to_owned(),
                parent: Some(ScopeId::new(0)),
            },
        ],
        entries: vec![NodeId::new(0), NodeId::new(1), NodeId::new(2)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = turn(start(graph), Event::default());
    let (mut state, _) = turn(state, admit(None, 0));
    for id in [3, 1, 2] {
        (state, _) = turn(state, admit(Some(FiringId::new(id)), 1));
    }
    let mut expected = vec![
        Command::Acquire(ScopeId::new(0)),
        Command::Acquire(ScopeId::new(1)),
    ];
    assert_eq!(owed(&state), expected);
    let pending = state.pending_starts();
    let mut ids = Vec::new();
    for command in &pending {
        if let Command::Start { firing, .. } = command {
            ids.push(firing.get());
        }
    }
    assert_eq!(ids, [1, 2, 3]);
    expected.extend(pending);
    for id in [2, 3, 1] {
        (state, _) = turn(
            state,
            Event::StepStarted {
                firing: FiringId::new(id),
                attempt: 1,
            },
        );
    }
    assert_eq!(owed(&state), expected);
    Ok(())
}
