use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::{Command, Event, Out, apply, replay, start, yaml};
use std::collections::VecDeque;
use std::rc::Rc;

type TestResult = Result<(), Box<dyn std::error::Error>>;
const SOURCE: &str = include_str!("../examples/parallel.yaml");

#[test]
fn dependency_edges_form_a_diamond() -> TestResult {
    let checked = yaml::load(SOURCE)?;
    let graph = checked.graph();
    let edges: Vec<_> = graph.edges.iter().map(|edge| (edge.from.get(), edge.to.get())).collect();
    assert_eq!(edges, [(0,1),(0,2),(1,3),(2,3),(3,4)]);
    assert_eq!(graph.entries.len(), 1);
    assert_eq!(graph.finish.map(|id| id.get()), Some(4));
    Ok(())
}

#[test]
fn rejects_ambiguous_or_invalid_dependencies() {
    for change in ["needs: [combine]", "needs: [seed, seed]", "needs: [missing]", "next: done"] {
        let bad = SOURCE.replacen("needs: [seed]", change, 1);
        let Err(error) = yaml::load(&bad) else { panic!("admitted {change}") };
        assert!((10..=11).contains(&error.line), "{error}");
    }
}

#[test]
fn parallel_yaml_executes_and_replays() -> TestResult {
    let checked = yaml::load(SOURCE)?;
    let finish = checked.graph().finish.ok_or("missing finish")?;
    let mut state = start(checked.clone());
    let mut queue = VecDeque::from([Event::default()]);
    let mut log = Vec::new();
    let mut started = Vec::new();
    let mut out = Out::default();
    for _ in 0..128 {
        let Some(event) = queue.pop_front() else { break };
        (state,out) = apply(state,event,out);
        assert!(state.errors().is_empty(), "{:?} started={started:?} records={:?}",state.errors(),out.records);
        log.append(&mut out.records);
        for command in out.commands.drain(..) {
            match command {
                Command::Admit { firing, attempt } => queue.push_back(Event::Admitted { firing, attempt, decision: Admission::Admit }),
                Command::Acquire(scope) => queue.push_back(Event::Acquired(scope)),
                Command::Release(_) => (),
                Command::Start { firing, attempt, node, config, .. } => {
                    started.push(node.get());
                    queue.push_back(Event::StepStarted { firing, attempt });
                    let mut outcome = Outcome::new(Status::Success, serde_json::Value::Null);
                    outcome.output = Rc::clone(&config);
                    queue.push_back(Event::Finished { firing, attempt, outcome });
                }
                Command::Resolve { firing, attempt, groups, .. } => {
                    let choices = groups.into_iter().map(|group| Choice {group:group.group,edge:group.candidates.first().map(|candidate| candidate.edge),blocked:false,draw:None,reason:None}).collect();
                    queue.push_back(Event::Routed {firing,attempt,choices});
                }
                Command::Finish {status,never_ran,..} => {
                    assert_eq!(status, RunStatus::Success, "{log:?}");
                    assert!(never_ran.is_empty());
                }
                other => return Err(format!("unexpected {other:?}").into()),
            }
        }
    }
    assert!(state.finished() && queue.is_empty());
    assert_eq!(started,[0,1,2,3,4]);
    assert_eq!(state.result(finish).ok_or("missing result")?.output.as_i64(), Some(42));
    let restored = replay(checked,&log)?;
    assert!(state.snapshot()? == restored.snapshot()?);
    Ok(())
}
