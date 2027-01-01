use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::{Command, Event, Out, apply, replay, start, yaml};
use serde_json::json;
use std::collections::VecDeque;

type TestResult = Result<(), Box<dyn std::error::Error>>;
const SOURCE: &str = include_str!("../examples/question.yaml");

fn respond(command: Command, queue: &mut VecDeque<Event>) -> TestResult {
    let event = match command {
        Command::Admit { firing, attempt } => Event::Admitted {
            firing,
            attempt,
            decision: Admission::Admit,
        },
        Command::Acquire(scope) => Event::Acquired(scope),
        Command::Release(_) => return Ok(()),
        Command::Start {
            node,
            firing,
            attempt,
            config,
            ..
        } => {
            queue.push_back(Event::StepStarted { firing, attempt });
            let output = if node.get() == 0 {
                assert_eq!(*config, json!({"question": "Which release should ship?"}));
                json!("v2.1")
            } else {
                assert_eq!(*config, json!("v2.1"));
                json!(config.as_str().ok_or("expected a release string")?)
            };
            Event::Finished {
                firing,
                attempt,
                outcome: Outcome::new(Status::Success, output),
            }
        }
        Command::Resolve {
            firing,
            attempt,
            groups,
            ..
        } => Event::Routed {
            firing,
            attempt,
            choices: groups
                .into_iter()
                .map(|group| Choice {
                    group: group.group,
                    edge: group.candidates.first().map(|candidate| candidate.edge),
                    blocked: false,
                    draw: None,
                    reason: None,
                })
                .collect(),
        },
        Command::Finish { status, .. } => {
            assert_eq!(status, RunStatus::Success);
            return Ok(());
        }
        _ => return Err("unexpected command".into()),
    };
    queue.push_back(event);
    Ok(())
}

#[test]
fn answer_reaches_finish_and_replays() -> TestResult {
    let checked = yaml::load(SOURCE)?;
    let graph = checked.graph();
    let mut nodes = graph
        .nodes
        .iter()
        .map(|node| (node.name.as_str(), node.kind.as_str()));
    assert_eq!(nodes.next(), Some(("review", "ask")));
    assert_eq!(nodes.next(), Some(("result", "noop")));
    assert_eq!(nodes.next(), None);
    let finish = graph.finish.ok_or("missing finish")?;
    assert_eq!(finish.get(), 1);
    let mut state = start(checked);
    let mut queue = VecDeque::from([Event::default()]);
    let mut out = Out::default();
    let mut log = Vec::new();
    for _ in 0..32 {
        let Some(event) = queue.pop_front() else {
            break;
        };
        (state, out) = apply(state, event, out);
        assert!(state.errors().is_empty());
        log.append(&mut out.records);
        for command in out.commands.drain(..) {
            respond(command, &mut queue)?;
        }
    }
    assert!(state.finished() && queue.is_empty());
    assert_eq!(
        state.result(finish).ok_or("missing answer")?.output,
        json!("v2.1").into()
    );
    let restored = replay(yaml::load(SOURCE)?, &log)?;
    assert!(restored.snapshot()? == state.snapshot()?);
    assert_eq!(
        restored.result(finish).ok_or("missing replay")?.output,
        json!("v2.1").into()
    );
    Ok(())
}

#[test]
fn question_limits_count_utf8_bytes() -> TestResult {
    let source = |text: &str| SOURCE.replace("Which release should ship?", text);
    yaml::load(&source("?"))?;
    let mut text = "é".repeat(2048);
    yaml::load(&source(&text))?;
    text.push('?');
    assert!(yaml::load(&source(&text)).is_err());
    Ok(())
}

#[test]
fn rejects_nonliteral_or_mixed_questions() {
    for action in [
        "ask: true",
        "ask: {question: 'Q'}",
        "ask: {output: selected}",
        "ask: {question: false, output: selected}",
        "ask: {question: '', output: selected}",
        "ask: {question: '   ', output: selected}",
        r#"ask: {question: "Q\t?", output: selected}"#,
        r#"ask: {question: "Q\u007f?", output: selected}"#,
        "ask: {question: 'Q ${{ input }}', output: selected}",
        "ask: {question: 'Q', output: bad-name}",
        "ask: {question: 'Q', output: selected, other: false}",
        "ask: {question: 'Q', output: selected}, step: ask",
        "ask: {question: 'Q', output: selected}, finish: {result: selected}",
        "ask: {question: 'Q', output: selected}, set: {output: x, value: '1'}",
    ] {
        let source = format!("version: scarlett/v1\nsteps:\n  - {{id: review, {action}}}\n");
        let Err(error) = yaml::load(&source) else {
            panic!("accepted {action}")
        };
        assert_eq!(error.line, 3, "{error}");
    }
}

#[test]
fn sibling_cannot_read_answer_before_join() -> TestResult {
    let source = "version: scarlett/v1
steps:
  - id: split
    together:
      branches:
        - label: human
          steps:
            - id: review
              ask: {question: 'Q?', output: selected}
        - label: other
          steps:
            - id: work
              set: {output: number, value: '1'}
  - id: result
    finish: {result: selected}
";
    yaml::load(source)?;
    assert!(yaml::load(&source.replace("'1'", "'$selected'")).is_err());
    Ok(())
}

#[test]
fn outputs_require_unique_names_and_ancestor_producers() -> TestResult {
    let source = SOURCE.replace(
        "  - id: result",
        "  - id: copy\n    set: {output: copied, value: '$selected'}\n  - id: result",
    );
    yaml::load(&source)?;
    assert!(yaml::load(&source.replace("output: copied", "output: selected")).is_err());
    assert!(yaml::load(&source.replace("id: copy", "id: copy\n    needs: []")).is_err());
    assert!(yaml::load(&SOURCE.replace("id: result", "id: result\n    needs: []")).is_err());
    Ok(())
}
