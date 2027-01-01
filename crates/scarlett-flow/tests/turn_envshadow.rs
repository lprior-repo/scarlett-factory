use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph() -> Graph {
    let mut loop_node = Node::new("loop");
    loop_node.join = Join::Any;
    loop_node.max_firings = 2;
    loop_node.config = Rc::new(json!({
        "previous_output": "${{ nodes.loop.output }}",
        "previous_kv": "${{ kv.marker }}",
        "missing": "${{ nodes.ghost.output }}"
    }));
    let mut finish = Node::new("finish");
    finish.config = Rc::new(json!({
        "last_output": "${{ nodes.loop.output }}",
        "last_kv": "${{ kv.marker }}",
        "missing": "${{ nodes.ghost.output }}"
    }));
    let mut back = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(0));
    back.back = true;
    back.when = Some("generation == 0".to_owned());
    let exit = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1));
    loop_node.groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])];
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![loop_node, finish],
        edges: vec![back, exit],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn start_step(
    state: State,
    firing: FiringId,
    expected_config: serde_json::Value,
) -> Result<(State, FiringId), String> {
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let next = match out.commands.as_slice() {
        [
            Command::Acquire(_),
            Command::Start {
                firing,
                node,
                generation,
                config,
                ..
            },
        ]
        | [
            Command::Start {
                firing,
                node,
                generation,
                config,
                ..
            },
        ] => {
            if *node != NodeId::new(0) || *generation > 1 || &**config != &expected_config {
                return Err(format!("unexpected loop start: {out:?}"));
            }
            *firing
        }
        commands => return Err(format!("unexpected admission commands: {commands:?}")),
    };
    let (state, started) = apply_event(
        state,
        Event::StepStarted {
            firing: next,
            attempt: 1,
        },
    );
    if !started.commands.is_empty() {
        return Err(format!("step started emitted commands: {started:?}"));
    }
    Ok((state, next))
}

fn finish_step(state: State, firing: FiringId, output: &str, marker: &str) -> State {
    apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: {
                let mut outcome = Outcome::new(Status::Success, json!({"value": output}));
                outcome.kv.insert("marker".to_owned(), json!(marker));
                outcome
            },
        },
    )
    .0
}

fn choice(edge: u32) -> Choice {
    Choice {
        group: 0,
        edge: Some(EdgeId::new(edge)),
        draw: None,
        reason: None,
        blocked: false,
    }
}

#[test]
fn loop_reentry_lazily_projects_previous_result_and_final_visibility() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let first = match out.commands.as_slice() {
        [
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            },
        ] => *firing,
        commands => return Err(format!("unexpected root admission: {commands:?}")),
    };
    let (state, first) = start_step(
        state,
        first,
        json!({"previous_output": null, "previous_kv": null, "missing": null}),
    )?;
    let state = finish_step(state, first, "first", "first-kv");
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: first,
            attempt: 1,
            choices: vec![choice(0)],
        },
    );
    let second_admission = match out.commands.as_slice() {
        [
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            },
        ] => *firing,
        commands => return Err(format!("unexpected reentry admission: {commands:?}")),
    };
    let (state, second) = start_step(
        state,
        second_admission,
        json!({
            "previous_output": {"value": "first"},
            "previous_kv": "first-kv",
            "missing": null
        }),
    )?;
    let state = finish_step(state, second, "second", "second-kv");
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: second,
            attempt: 1,
            choices: vec![choice(1)],
        },
    );
    let finish_admission = match out.commands.as_slice() {
        [
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            },
        ] => *firing,
        commands => return Err(format!("unexpected finish admission: {commands:?}")),
    };
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(finish_admission),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let finish_firing = match out.commands.as_slice() {
        [
            Command::Acquire(_),
            Command::Start {
                firing,
                node,
                generation,
                scope,
                config,
                ..
            },
        ]
        | [
            Command::Start {
                firing,
                node,
                generation,
                scope,
                config,
                ..
            },
        ] => {
            assert_eq!(*node, NodeId::new(1));
            assert_eq!(*generation, 1);
            assert_eq!(*scope, ScopeId::new(0));
            assert_eq!(
                &**config,
                &json!({
                    "last_output": {"value": "second"},
                    "last_kv": "second-kv",
                    "missing": null
                })
            );
            *firing
        }
        commands => return Err(format!("unexpected finish commands: {commands:?}")),
    };
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: finish_firing,
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: finish_firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"terminal": "second"})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: finish_firing,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    assert_eq!(state.status(), RunStatus::Success);
    assert_eq!(
        state
            .result(NodeId::new(1))
            .map(|result| Rc::clone(&result.output)),
        Some(Rc::new(json!({"terminal": "second"})))
    );
    Ok(())
}

#[test]
fn inner_scope_shadows_outer_binding_of_same_name() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let first = match out.commands.as_slice() {
        [Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }] => *firing,
        commands => return Err(format!("unexpected root admission: {commands:?}")),
    };
    let (state, first) = start_step(
        state,
        first,
        json!({"previous_output": null, "previous_kv": null, "missing": null}),
    )?;
    let state = finish_step(state, first, "outer", "outer-marker");
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: first,
            attempt: 1,
            choices: vec![choice(0)],
        },
    );
    let second_admission = match out.commands.as_slice() {
        [Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }] => *firing,
        commands => return Err(format!("unexpected inner admission: {commands:?}")),
    };
    let (state, second) = start_step(
        state,
        second_admission,
        json!({
            "previous_output": {"value": "outer"},
            "previous_kv": "outer-marker",
            "missing": null
        }),
    )?;
    let state = finish_step(state, second, "inner", "inner-marker");
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: second,
            attempt: 1,
            choices: vec![choice(1)],
        },
    );
    let finish_admission = match out.commands.as_slice() {
        [Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }] => *firing,
        commands => return Err(format!("unexpected finish admission: {commands:?}")),
    };
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(finish_admission),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let finish_firing = match out.commands.as_slice() {
        [Command::Acquire(_), Command::Start { firing, config, .. }]
        | [Command::Start { firing, config, .. }] => {
            assert_eq!(
                &**config,
                &json!({
                    "last_output": {"value": "inner"},
                    "last_kv": "inner-marker",
                    "missing": null
                })
            );
            *firing
        }
        commands => return Err(format!("unexpected finish commands: {commands:?}")),
    };
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: finish_firing,
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: finish_firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"terminal": "inner"})),
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Routed {
            firing: finish_firing,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert_eq!(state.status(), RunStatus::Success);
    Ok(())
}
