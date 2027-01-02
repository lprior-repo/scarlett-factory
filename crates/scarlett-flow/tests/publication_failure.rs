use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::{Command, Event, Out, Record, apply, replay, start, yaml};
use serde_json::json;
use std::collections::VecDeque;
use std::rc::Rc;

#[test]
fn publication_failure_survives_successful_finish_and_replay() -> Result<(), Box<dyn std::error::Error>> {
    let graph = yaml::load("entry: publish\nfinish: done\nnodes:\n  publish:\n    step: publish\n    config: {branch: main}\n    next: done\n  done:\n    step: noop\n")?;
    let mut state = start(graph.clone());
    let mut events = VecDeque::from([Event::Started {
        context: Rc::new(json!({"input": null})),
        entry: None,
        execution: 1,
        max_executions: 1,
    }]);
    let mut out = Out::default();
    let mut records: Vec<Record> = Vec::new();
    let mut publications = 0;
    while let Some(event) = events.pop_front() {
        (state, out) = apply(state, event, out);
        records.append(&mut out.records);
        for command in out.commands.drain(..) {
            match command {
                Command::Admit { firing, attempt } => events.push_back(Event::Admitted {
                    firing, attempt, decision: Admission::Admit,
                }),
                Command::Acquire(scope) => events.push_back(Event::Acquired(scope)),
                Command::Release(_) | Command::Finish { .. } => {}
                Command::Start { firing, node, attempt, .. } => {
                    let publishing = state.live().graph().nodes[node.as_usize()].kind == "publish";
                    let mut outcome = Outcome::new(if publishing { Status::Failure } else { Status::Success }, json!(null));
                    if publishing {
                        publications += 1;
                        outcome.class = Some("publish_failed".into());
                        outcome.message = Some("push rejected".into());
                    }
                    events.push_back(Event::StepStarted { firing, attempt });
                    events.push_back(Event::Finished { firing, attempt, outcome });
                }
                Command::Resolve { firing, attempt, groups, .. } => {
                    let choices = groups.into_iter().map(|group| Choice {
                        group: group.group,
                        edge: group.candidates.first().map(|candidate| candidate.edge),
                        blocked: false,
                        draw: None,
                        reason: None,
                    }).collect();
                    events.push_back(Event::Routed { firing, attempt, choices });
                }
                other => return Err(format!("unexpected command {other:?}").into()),
            }
        }
    }
    assert_eq!(publications, 1);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    let restored = replay(graph, &records).map_err(|error| format!("{error:?}"))?;
    assert_eq!(restored.status(), RunStatus::Failed);
    assert_eq!(state.snapshot()?, restored.snapshot()?);
    Ok(())
}
