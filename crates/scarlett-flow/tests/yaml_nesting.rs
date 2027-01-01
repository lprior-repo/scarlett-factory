use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::{Command, Event, Out, apply, replay, start, yaml};
use serde_json::Value;
use std::collections::VecDeque;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Run {
    status: RunStatus,
    output: Option<Value>,
    started: Vec<String>,
    skipped: Vec<String>,
}

fn run(source: &str, fail: Option<&str>) -> Result<Run, Box<dyn std::error::Error>> {
    let checked = yaml::load(source)?;
    let names: Vec<String> = checked
        .graph()
        .nodes
        .iter()
        .map(|node| node.name.to_string())
        .collect();
    let finish = checked.graph().finish.ok_or("missing finish")?;
    let mut state = start(checked.clone());
    let mut queue = VecDeque::from([Event::default()]);
    let mut log = Vec::new();
    let mut started = Vec::new();
    let mut status = None;
    let mut out = Out::default();
    for _ in 0..512 {
        let Some(event) = queue.pop_front() else {
            break;
        };
        (state, out) = apply(state, event, out);
        assert!(fail.is_some() || state.errors().is_empty(), "{:?}", state.errors());
        log.append(&mut out.records);
        for command in out.commands.drain(..) {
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
                    let name = names
                        .get(usize::try_from(node.get())?)
                        .ok_or("missing node")?
                        .to_owned();
                    let failed = fail == Some(name.as_str());
                    started.push(name);
                    queue.push_back(Event::StepStarted { firing, attempt });
                    let kind = if failed { Status::Failure } else { Status::Success };
                    let mut outcome = Outcome::new(kind, Value::Null);
                    if !failed {
                        outcome.output = config;
                    }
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
                    queue.push_back(Event::Routed {
                        firing,
                        attempt,
                        choices,
                    });
                }
                Command::Finish { status: done, .. } => status = Some(done),
                other => return Err(format!("unexpected {other:?}").into()),
            }
        }
    }
    assert!(state.finished() && queue.is_empty());
    let output = state.result(finish).map(|result| result.output.as_ref().clone());
    let restored = replay(checked, &log)?;
    assert!(state.snapshot()? == restored.snapshot()?);
    assert_eq!(restored.result(finish).map(|result| result.output.as_ref().clone()), output);
    let skipped = names
        .into_iter()
        .filter(|name| !started.contains(name))
        .collect();
    Ok(Run {
        status: status.ok_or("run never finished")?,
        output,
        started,
        skipped,
    })
}

fn number(run: &Run) -> Option<i64> {
    run.output.as_ref().and_then(Value::as_i64)
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

fn rejected(source: &str) -> Result<scarlett_flow::yaml_guard::Error, Box<dyn std::error::Error>> {
    match yaml::load(source) {
        Err(error) => Ok(error),
        Ok(_) => Err(format!("unexpectedly admitted workflow: {source}").into()),
    }
}

const REJOIN: &str = "version: scarlett/v1
steps:
  - id: seed
    set: {output: score, value: '15'}
  - id: route
    choose:
      branches:
        - when: '$score >= 10'
          steps:
            - id: big
              set: {output: tier, value: '$score * 2'}
      otherwise:
        steps:
          - id: small
            set: {output: tier, value: '$score + 1'}
  - id: after
    set: {output: total, value: '$tier + 100'}
  - id: done
    finish: {result: total}
";

#[test]
fn continuing_branches_rejoin_and_every_branch_output_is_visible() -> TestResult {
    let big = run(REJOIN, None)?;
    assert_eq!(big.status, RunStatus::Success);
    assert_eq!(number(&big), Some(130));
    assert_eq!(
        big.started,
        names(&["seed", "route", "big", "route__join", "route__tier", "after", "done", "__choice_result"])
    );
    assert_eq!(big.skipped, names(&["small"]));
    let small = run(&REJOIN.replace("'15'", "'5'"), None)?;
    assert_eq!(small.status, RunStatus::Success);
    assert_eq!(number(&small), Some(106));
    assert_eq!(small.skipped, names(&["big"]));
    Ok(())
}

const MIXED: &str = "version: scarlett/v1
steps:
  - id: seed
    set: {output: score, value: '25'}
  - id: route
    choose:
      branches:
        - when: '$score >= 20'
          steps:
            - id: jackpot
              set: {output: prize, value: '$score * 3'}
            - id: pay
              finish: {result: prize}
        - when: '$score >= 10'
          steps:
            - id: mid
              set: {output: bonus, value: '$score + 1'}
      otherwise: base
  - id: base
    set: {output: floor, value: '$score + 1'}
  - id: after
    set: {output: total, value: '$floor * 2'}
  - id: done
    finish: {result: total}
";

#[test]
fn a_terminal_branch_and_a_continuing_branch_share_the_following_steps() -> TestResult {
    let jackpot = run(MIXED, None)?;
    assert_eq!(jackpot.status, RunStatus::Success);
    assert_eq!(number(&jackpot), Some(75));
    assert_eq!(jackpot.started, names(&["seed", "route", "jackpot", "pay", "__choice_result"]));
    assert_eq!(jackpot.skipped, names(&["mid", "base", "after", "done"]));
    let mid = run(&MIXED.replace("'25'", "'15'"), None)?;
    assert_eq!(number(&mid), Some(32));
    assert_eq!(mid.started, names(&["seed", "route", "mid", "base", "after", "done", "__choice_result"]));
    assert_eq!(mid.skipped, names(&["jackpot", "pay"]));
    let base = run(&MIXED.replace("'25'", "'5'"), None)?;
    assert_eq!(number(&base), Some(12));
    assert_eq!(base.skipped, names(&["jackpot", "pay", "mid"]));
    Ok(())
}

const CHOOSE_IN_TOGETHER: &str = "version: scarlett/v1
steps:
  - id: seed
    set: {output: base, value: '12'}
  - id: fan
    together:
      branches:
        - label: left
          steps:
            - id: left_one
              set: {output: l, value: '$base + 1'}
        - label: right
          steps:
            - id: pick
              choose:
                branches:
                  - when: '$base >= 10'
                    steps:
                      - id: high
                        set: {output: r, value: '$base * 3'}
                otherwise:
                  steps:
                    - id: low
                      set: {output: r, value: '0 - $base'}
            - id: right_after
              set: {output: r2, value: '$r + 1'}
  - id: combine
    set: {output: answer, value: '$l + $r2'}
  - id: done
    finish: {result: answer}
";

#[test]
fn choose_inside_together_runs_one_arm_and_joins_both_branches() -> TestResult {
    let high = run(CHOOSE_IN_TOGETHER, None)?;
    assert_eq!(high.status, RunStatus::Success);
    assert_eq!(number(&high), Some(50));
    assert_eq!(high.skipped, names(&["low"]));
    let low = run(&CHOOSE_IN_TOGETHER.replace("'12'", "'4'"), None)?;
    assert_eq!(low.status, RunStatus::Success);
    assert_eq!(number(&low), Some(2));
    assert_eq!(low.skipped, names(&["high"]));
    for name in ["left_one", "pick", "right_after", "combine", "done"] {
        assert!(high.started.contains(&name.to_owned()), "{name}");
        assert!(low.started.contains(&name.to_owned()), "{name}");
    }
    Ok(())
}

const TOGETHER_IN_CHOOSE: &str = "version: scarlett/v1
steps:
  - id: seed
    set: {output: base, value: '4'}
  - id: route
    choose:
      branches:
        - when: '$base >= 3'
          steps:
            - id: fan
              together:
                branches:
                  - label: a
                    steps:
                      - id: a1
                        set: {output: a, value: '$base + 1'}
                  - label: b
                    steps:
                      - id: b1
                        set: {output: b, value: '$base + 2'}
            - id: sum
              set: {output: c, value: '$a + $b'}
      otherwise:
        steps:
          - id: zero
            set: {output: c, value: '0'}
  - id: after
    set: {output: total, value: '$c * 10'}
  - id: done
    finish: {result: total}
";

#[test]
fn together_inside_choose_joins_before_the_branch_continues() -> TestResult {
    let taken = run(TOGETHER_IN_CHOOSE, None)?;
    assert_eq!(taken.status, RunStatus::Success);
    assert_eq!(number(&taken), Some(110));
    assert_eq!(taken.skipped, names(&["zero"]));
    let position = |name: &str| taken.started.iter().position(|started| started == name);
    assert!(position("sum") > position("a1") && position("sum") > position("b1"));
    let other = run(&TOGETHER_IN_CHOOSE.replace("'4'", "'1'"), None)?;
    assert_eq!(number(&other), Some(0));
    assert_eq!(other.skipped, names(&["fan", "a1", "b1", "sum"]));
    Ok(())
}

#[test]
fn failure_inside_a_nested_branch_fails_the_run_and_skips_its_continuation() -> TestResult {
    let failed = run(TOGETHER_IN_CHOOSE, Some("a1"))?;
    assert_eq!(failed.status, RunStatus::Failed);
    assert_eq!(failed.skipped, names(&["sum", "zero", "after"]));
    assert!(failed.started.contains(&"b1".to_owned()));
    let failed = run(CHOOSE_IN_TOGETHER, Some("high"))?;
    assert_eq!(failed.status, RunStatus::Failed);
    assert!(failed.skipped.contains(&"right_after".to_owned()));
    assert!(failed.started.contains(&"left_one".to_owned()));
    Ok(())
}

#[test]
fn legacy_terminal_branches_keep_their_digest() -> TestResult {
    let digest = yaml::load(include_str!("../examples/branching.yaml"))?.digest();
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(hex, "36475ecfaa0ffd0d94ee5618824904ca17b6111a5e4f50f52935cc74f4903aa7");
    Ok(())
}

#[test]
fn outputs_missing_on_any_path_are_rejected_at_load() -> TestResult {
    let only_one = REJOIN.replace("set: {output: tier, value: '$score + 1'}", "set: {output: other, value: '$score + 1'}");
    let error = rejected(&only_one)?;
    assert!(error.to_string().contains("not provided by every choose branch"), "{error}");
    let finish = only_one.replace("$tier + 100", "100").replace("result: total", "result: tier");
    assert!(rejected(&finish)?.to_string().contains("not provided by every choose branch"));
    let named = MIXED.replace("'$floor * 2'", "'$bonus * 2'");
    let error = rejected(&named)?;
    assert!(error.to_string().contains("not provided by every choose branch"), "{error}");
    let sibling = CHOOSE_IN_TOGETHER.replace("'$r + 1'", "'$l + 1'");
    assert!(rejected(&sibling)?.to_string().contains("unknown output reference"));
    Ok(())
}

fn deeper(inner: &str) -> String {
    format!(
        "version: scarlett/v1
steps:
  - id: seed
    set: {{output: base, value: '1'}}
{inner}  - id: done
    finish: {{result: base}}
"
    )
}

#[test]
fn nesting_deeper_than_two_controls_is_rejected_with_a_location() -> TestResult {
    let leaf = "set: {output: leaf, value: '1'}";
    let together = |id: &str, body: &str| {
        format!("together: {{branches: [{{label: {id}, steps: [{{id: {id}_step, {body}}}]}}]}}")
    };
    let choose = |id: &str, body: &str| {
        format!("choose: {{branches: [{{when: 'true', steps: [{{id: {id}_step, {body}}}]}}], otherwise: {{steps: [{{id: {id}_other, {leaf}}}]}}}}")
    };
    let cases = [
        together("t1", &choose("c1", &together("t2", leaf))),
        choose("c1", &together("t1", &choose("c2", leaf))),
        choose("c1", &choose("c2", &choose("c3", leaf))),
        together("t1", &together("t2", &choose("c1", leaf))),
    ];
    for (index, body) in cases.iter().enumerate() {
        let source = deeper(&format!("  - id: top{index}\n    {body}\n"));
        let error = rejected(&source)?;
        assert!(error.to_string().contains("deeper than depth 2"), "{index}: {error}");
        assert!(error.line >= 5, "{index}: {error}");
    }
    let allowed = [
        together("t1", &choose("c1", leaf)),
        choose("c1", &together("t1", leaf)),
    ];
    for body in &allowed {
        let source = deeper(&format!("  - id: top\n    {body}\n"));
        assert!(yaml::load(&source).is_ok(), "{source}");
    }
    Ok(())
}
