use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::graph::NodeId;
use scarlett_flow::{Command, Event, Out, apply, owed, replay, start, yaml};
use serde_json::json;
use std::collections::VecDeque;

const VERIFIED: &str = r#"name: verified-change
finish: review
nodes:
  implement:
    run: ./implement.sh
    next: verify
  verify:
    join: any
    budget: { max_firings: 3, timeout: 10m }
    run: ./verify.sh
    select:
      - when: ${{ status == 'success' }}
        to: review
      - when: ${{ generation < 2 }}
        to: verify
        back: true
      - to: report_failure
  review:
    run: ./review.sh
  report_failure:
    run: ./report.sh
"#;

#[test]
fn dedicated_restart_destinations_do_not_start_on_first_execution()
-> Result<(), Box<dyn std::error::Error>> {
    let source = "nodes:\n  main: {step: noop, next: {to: recovery, restart: true}}\n  recovery: {step: noop}\n";
    let checked = yaml::load(source)?;
    assert_eq!(checked.graph().entries, [NodeId::new(0)]);
    assert!(checked.graph().edges[0].restart);
    let bad = source.replace("nodes:", "entries: [main]\nentry: recovery\nnodes:");
    assert!(yaml::load(&bad).is_err());
    Ok(())
}

#[test]
fn malformed_workflows_retain_pointer_locations_and_scope_dependencies()
-> Result<(), Box<dyn std::error::Error>> {
    let checked = yaml::load(
        "scopes: {child: {parent: parent}, parent: {}}\nnodes: {a: {step: noop, scope: child}}",
    )?;
    assert_eq!(
        checked.graph().scopes[1].parent,
        Some(scarlett_flow::ids::ScopeId::new(2))
    );
    for (source, line) in [
        (
            "name: flow\nnodes:\n  a/b~c: {run: test, next: missing}\n",
            3,
        ),
        ("name: flow\nfeature: false\nnodes: {a: {step: noop}}", 2),
        ("nodes: {a: {step: noop}}\nentries: [a, b]", 2),
        ("nodes: {a: {step: noop}}\nfinish: missing", 2),
    ] {
        let error = yaml::load(source)
            .err()
            .ok_or("bad workflow was admitted")?;
        assert_eq!(error.line, line, "{error}");
    }
    Ok(())
}

fn trace(
    source: &str,
    failures: u32,
) -> Result<(Vec<(String, u32)>, RunStatus), Box<dyn std::error::Error>> {
    let mut state = start(yaml::load(source)?);
    let mut events = VecDeque::from([Event::default()]);
    let mut out = Out::default();
    let mut log = Vec::new();
    let mut steps = Vec::new();
    let mut finish = None;
    while let Some(event) = events.pop_front() {
        (state, out) = apply(state, event, out);
        assert!(state.errors().is_empty(), "{:?}", state.errors());
        log.append(&mut out.records);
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
                    generation,
                    config,
                    ..
                } => {
                    let definition = &state.live().graph().nodes[node.as_usize()];
                    assert_eq!(definition.kind, "process");
                    let command = config["command"]
                        .as_str()
                        .ok_or("missing process command")?;
                    steps.push((command.into(), generation));
                    let status = if definition.name == "verify" && generation < failures {
                        Status::Failure
                    } else {
                        Status::Success
                    };
                    events.push_back(Event::StepStarted { firing, attempt });
                    events.push_back(Event::Finished {
                        firing,
                        attempt,
                        outcome: Outcome::new(status, json!({"round": generation})),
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
    let terminal = finish.ok_or("workflow did not finish")?;
    let recovered = replay(yaml::load(source)?, &log)?;
    assert!(recovered.finished());
    assert_eq!(recovered.status(), terminal);
    assert!(owed(&recovered).is_empty());
    assert_eq!(state.snapshot()?, recovered.snapshot()?);
    Ok((steps, terminal))
}

#[test]
fn review_decides_after_a_failed_round_but_missing_review_fails()
-> Result<(), Box<dyn std::error::Error>> {
    for failures in 0..=3 {
        let (steps, status) = trace(VERIFIED, failures)?;
        let last = failures.min(2);
        let mut expected = vec![("./implement.sh".to_owned(), 0)];
        expected.extend((0..=last).map(|generation| ("./verify.sh".to_owned(), generation)));
        let (command, expected_status) = if failures == 3 {
            ("./report.sh", RunStatus::Failed)
        } else {
            ("./review.sh", RunStatus::Success)
        };
        expected.push((command.into(), last));
        assert_eq!(steps, expected);
        assert_eq!(status, expected_status);
    }
    let any_failure = VERIFIED.replace("finish: review\n", "");
    assert_eq!(trace(&any_failure, 1)?.1, RunStatus::Failed);
    Ok(())
}
