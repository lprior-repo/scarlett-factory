use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::{Command, Event, Out, apply, replay, start, yaml};
use std::collections::VecDeque;

type TestResult = Result<(), Box<dyn std::error::Error>>;
const SOURCE: &str = include_str!("../examples/branching.yaml");

#[test]
fn ordered_choices_execute_one_branch_and_replay() -> TestResult {
    for (score, expected, winner) in [
        ("25", 3, "high_tier"),
        ("15", 2, "mid_tier"),
        ("5", 1, "fallback_tier"),
    ] {
        run_choice(&SOURCE.replace("10 + 5", score), expected, winner)?;
    }
    Ok(())
}

fn run_choice(source: &str, expected: i64, winner: &str) -> TestResult {
    let checked = yaml::load(source)?;
    let finish = checked.graph().finish.ok_or("missing finish")?;
    let mut state = start(yaml::load(source)?);
    let mut queue = VecDeque::from([Event::default()]);
    let mut log = Vec::new();
    let mut started = Vec::new();
    let mut out = Out::default();
    for _ in 0..128 {
        let Some(event) = queue.pop_front() else {
            break;
        };
        (state, out) = apply(state, event, out);
        assert!(state.errors().is_empty(), "{:?}", state.errors());
        log.append(&mut out.records);
        for command in out.commands.drain(..) {
            apply_command(command, &mut queue, &mut started)?;
        }
    }
    assert!(state.finished() && queue.is_empty());
    assert_eq!(
        state
            .result(finish)
            .ok_or("missing result")?
            .output
            .as_i64(),
        Some(expected)
    );
    let names = started
        .iter()
        .map(|index| {
            checked
                .graph()
                .nodes
                .get(*index)
                .map(|node| node.name.as_str())
                .ok_or("missing node")
        })
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        names
            .into_iter()
            .filter(|name| ["high_tier", "mid_tier", "fallback_tier"].contains(name))
            .collect::<Vec<_>>(),
        [winner]
    );
    let restored = replay(checked, &log)?;
    assert!(state.snapshot()? == restored.snapshot()?);
    Ok(())
}

fn apply_command(
    command: Command,
    queue: &mut VecDeque<Event>,
    started: &mut Vec<usize>,
) -> TestResult {
    match command {
        Command::Admit { firing, attempt } => queue.push_back(Event::Admitted {
            firing,
            attempt,
            decision: Admission::Admit,
        }),
        Command::Acquire(scope) => queue.push_back(Event::Acquired(scope)),
        Command::Release(_) => (),
        Command::Start {
            firing,
            attempt,
            node,
            config,
            ..
        } => {
            started.push(usize::try_from(node.get())?);
            queue.push_back(Event::StepStarted { firing, attempt });
            let mut outcome = Outcome::new(Status::Success, serde_json::Value::Null);
            outcome.output = config;
            queue.push_back(Event::Finished {
                firing,
                attempt,
                outcome,
            });
        }
        Command::Resolve {
            firing,
            attempt,
            groups,
            ..
        } => {
            let choices = groups.into_iter().map(first_choice).collect();
            queue.push_back(Event::Routed {
                firing,
                attempt,
                choices,
            });
        }
        Command::Finish { status, .. } => assert_eq!(status, RunStatus::Success),
        other => return Err(format!("unexpected {other:?}").into()),
    }
    Ok(())
}

fn first_choice(group: scarlett_flow::engine::Proposal) -> Choice {
    Choice {
        group: group.group,
        edge: group.candidates.first().map(|candidate| candidate.edge),
        blocked: false,
        draw: None,
        reason: None,
    }
}

#[test]
fn finish_alias_spellings_are_equivalent() -> TestResult {
    for alias in ["tier_code", "$tier_code", "$step.tier_code"] {
        run_choice(
            &SOURCE.replace("result: tier_code", &format!("result: {alias}")),
            2,
            "mid_tier",
        )?;
    }
    Ok(())
}

#[test]
fn branch_errors_report_the_original_source_line() -> TestResult {
    for (old, new, marker) in [
        ("value: \"3\"", "value: \"$missing\"", "value: \"$missing\""),
        (
            "set:\n                output: tier_code\n                value: \"3\"",
            "set: false",
            "set: false",
        ),
        (
            "when: \"$score >= 20\"",
            "when: \"$missing >= 20\"",
            "when: \"$missing >= 20\"",
        ),
        (
            "result: tier_code",
            "result: $step.missing",
            "result: $step.missing",
        ),
    ] {
        let source = SOURCE.replacen(old, new, 1);
        let expected = source
            .lines()
            .position(|line| line.contains(marker))
            .ok_or("test marker missing")?
            + 1;
        let Err(error) = yaml::load(&source) else {
            return Err("invalid choice admitted".into());
        };
        assert_eq!(error.line, expected, "{error}");
    }
    Ok(())
}

#[test]
fn rejects_unsupported_choice_mixes_and_scope_leaks() {
    for (old, new) in [
        ("otherwise: fallback_tier", "otherwise: compute_score"),
        ("result: fallback_code", "result: tier_code"),
        ("id: high_tier", "id: compute_score"),
        (
            "id: route_decision",
            "id: route_decision\n    needs: [compute_score]",
        ),
        ("result: tier_code", "result: missing"),
        ("id: high_tier", "id: __choice_result"),
        (
            "choose:\n      branches:",
            "choose:\n      extra: true\n      branches:",
        ),
    ] {
        assert!(
            yaml::load(&SOURCE.replacen(old, new, 1)).is_err(),
            "admitted {new}"
        );
    }
}
