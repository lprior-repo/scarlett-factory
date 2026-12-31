use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::{Command, Event, Out, apply, start, yaml};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::rc::Rc;

const SERIAL: &str = r#"entry: collect
finish: sink
nodes:
  collect:
    step: noop
    for_each: {items: "${{ input.items }}", parallel: false, max_iterations: 3}
    config: {v: "${{ item }}", i: "${{ index }}"}
    next: sink
  sink:
    step: noop
    config: {received: "${{ input }}", published: "${{ nodes.collect.output }}"}
"#;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn execute(source: &str, input: Value, expected: Option<Value>) -> TestResult {
    let checked = yaml::load(source)?;
    let graph = checked.graph();
    if expected.is_some() {
        let finish = graph.finish.ok_or("missing explicit finish")?;
        assert_eq!(graph.nodes[finish.as_usize()].name, "sink");
    }
    let mut state = start(checked);
    let mut events = VecDeque::from([Event::Started {
        context: Rc::new(json!({"input": input})),
        entry: None,
        execution: 1,
        max_executions: 1,
    }]);
    let mut out = Out::default();
    let mut finish = None;
    let mut body_count = 0usize;
    let mut published = false;
    let mut received = false;
    while let Some(event) = events.pop_front() {
        assert!(finish.is_none(), "host work remained after finish");
        (state, out) = apply(state, event, out);
        for command in out.commands.drain(..) {
            match command {
                Command::Admit { firing, attempt } => events.push_back(Event::Admitted {
                    firing,
                    attempt,
                    decision: Admission::Admit,
                }),
                Command::Acquire(scope) => events.push_back(Event::Acquired(scope)),
                Command::Release(_) => {}
                Command::Start {
                    firing,
                    node,
                    attempt,
                    config,
                    ..
                } => {
                    assert!(finish.is_none(), "step started after finish");
                    let definition = &state.live().graph().nodes[node.as_usize()];
                    assert_eq!(definition.kind, "noop");
                    match definition.name.as_str() {
                        "collect" => {
                            assert!(!published);
                            assert_eq!(Some(config.as_ref()), expected.as_ref());
                            published = true;
                        }
                        "sink" => {
                            assert!(published && !received);
                            assert_eq!(config.get("received"), expected.as_ref());
                            assert_eq!(config.get("published"), expected.as_ref());
                            received = true;
                        }
                        _ if config.get("v").is_some() && config.get("i").is_some() => {
                            assert!(!published && body_count < 3);
                            if let Some(results) = &expected {
                                assert_eq!(Some(config.as_ref()), results.get(body_count));
                            }
                            body_count += 1;
                        }
                        _ => {}
                    }
                    events.push_back(Event::StepStarted { firing, attempt });
                    events.push_back(Event::Finished {
                        firing,
                        attempt,
                        outcome: Outcome::new(Status::Success, Rc::unwrap_or_clone(config)),
                    });
                }
                Command::Resolve {
                    firing,
                    attempt,
                    groups,
                    ..
                } => {
                    let choices = groups
                        .into_iter()
                        .map(|group| Choice {
                            group: group.group,
                            edge: group.candidates.first().map(|candidate| candidate.edge),
                            blocked: false,
                            draw: None,
                            reason: None,
                        })
                        .collect();
                    events.push_back(Event::Routed {
                        firing,
                        attempt,
                        choices,
                    });
                }
                Command::Finish {
                    status, restart, ..
                } => {
                    assert!(restart.is_none());
                    assert!(finish.replace(status).is_none());
                }
                other => return Err(format!("unexpected command {other:?}").into()),
            }
        }
    }
    assert!(state.finished(), "stalled: {:?}", state.errors());
    assert_eq!(finish, Some(state.status()));
    if let Some(results) = expected {
        assert_eq!(state.status(), RunStatus::Success, "{:?}", state.errors());
        assert_eq!(body_count, results.as_array().ok_or("expected list")?.len());
        assert!(published && received);
    } else {
        assert_eq!(state.status(), RunStatus::Failed);
        assert!(!published && !received);
    }
    Ok(())
}

#[test]
fn empty_input_publishes_an_empty_array_without_running_the_body() -> TestResult {
    execute(SERIAL, json!({"items": []}), Some(json!([])))
}

#[test]
fn exact_bound_preserves_duplicates_nulls_and_positions() -> TestResult {
    execute(
        SERIAL,
        json!({"items": ["same", null, "same"]}),
        Some(json!([
            {"v": "same", "i": 0},
            {"v": null, "i": 1},
            {"v": "same", "i": 2}
        ])),
    )
}

#[test]
fn incoming_edge_seeds_the_loop_from_the_predecessor_output() -> TestResult {
    let source = SERIAL.replace("entry: collect", "entry: source")
        + r#"  source:
    step: noop
    config: {items: "${{ input.from_source }}"}
    next: collect
"#;
    execute(
        &source,
        json!({"items": ["wrong"], "from_source": [9, 2]}),
        Some(json!([{"v": 9, "i": 0}, {"v": 2, "i": 1}])),
    )
}

#[test]
fn overflow_and_non_lists_fail_without_publishing_partial_results() -> TestResult {
    let source = SERIAL.replace("finish: sink\n", "");
    for input in [
        json!({"items": [1, 2, 3, 4]}),
        json!({"items": "abc"}),
        json!({"items": {"key": 1}}),
        json!({"items": null}),
        json!({}),
    ] {
        execute(&source, input, None)?;
    }
    Ok(())
}

#[test]
fn generated_nodes_are_not_user_addressable() {
    for path in ["entry: __serial_1_seed", "finish: __serial_1_head"] {
        let source = format!(
            "{path}\nnodes:\n  collect: {{step: noop, for_each: {{items: [1], parallel: false, max_iterations: 2}}}}"
        );
        assert!(yaml::load(&source).is_err());
    }
    let source = SERIAL.replace("next: sink", "next: __serial_1_body");
    assert!(yaml::load(&source).is_err());
}

#[test]
fn serial_bindings_leave_field_names_and_text_literals_intact() -> TestResult {
    let source = SERIAL.replace(
        "v: \"${{ item }}\"",
        "v: \"${{ [item, input.item, 'item', input.index, inputs[0]] }}\"",
    );
    execute(
        &source,
        json!({"items": ["x"], "item": 5, "index": 12}),
        Some(json!([{"v": ["x", 5, "item", 12, null], "i": 0}])),
    )
}

#[test]
fn serial_iteration_requires_a_positive_bound() {
    let source = SERIAL.replace("max_iterations: 3", "max_iterations: 0");
    assert!(yaml::load(&source).is_err());
}

#[test]
fn budget_derives_iteration_bound_when_max_iterations_absent() -> TestResult {
    let source = SERIAL.replace(
        "for_each: {items: \"${{ input.items }}\", parallel: false, max_iterations: 3}",
        "for_each: {items: \"${{ input.items }}\", parallel: false}\n    budget: {max_firings: 3}",
    );
    execute(
        &source,
        json!({"items": ["same", null, "same"]}),
        Some(json!([
            {"v": "same", "i": 0},
            {"v": null, "i": 1},
            {"v": "same", "i": 2}
        ])),
    )
}

#[test]
fn neither_max_iterations_nor_budget_rejects() {
    let source = SERIAL.replace(", max_iterations: 3", "");
    assert!(yaml::load(&source).is_err());
}

#[test]
fn explicit_max_iterations_is_authoritative_over_budget() -> TestResult {
    let source = SERIAL
        .replace("max_iterations: 3", "max_iterations: 2")
        .replace("    config:", "    budget: {max_firings: 3}\n    config:");
    // Two items fit the explicit bound; three exceed it even though
    // budget.max_firings would admit three.
    execute(
        &source,
        json!({"items": ["a", "b"]}),
        Some(json!([{"v": "a", "i": 0}, {"v": "b", "i": 1}])),
    )?;
    execute(&source, json!({"items": ["a", "b", "c"]}), None)
}
