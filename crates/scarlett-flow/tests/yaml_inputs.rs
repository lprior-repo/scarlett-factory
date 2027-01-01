use std::collections::VecDeque;
use std::rc::Rc;

use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::yaml::inputs::{self, KEY};
use scarlett_flow::{Command, Event, Out, apply, replay, start, yaml};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn doc(declaration: &str) -> String {
    format!("inputs:\n{declaration}nodes:\n  only: {{step: noop}}\n")
}

fn resolve(declaration: &str, supplied: Value) -> Result<Value, String> {
    let checked = yaml::load(&doc(declaration)).map_err(|error| error.to_string())?;
    inputs::resolve(checked.graph(), json!({"inputs": supplied}))
}

fn rejected(declaration: &str) -> String {
    match yaml::load(&doc(declaration)) {
        Err(error) => format!("{}@{}:{}", error.message, error.line, error.column),
        Ok(_) => panic!("admitted declaration: {declaration}"),
    }
}

fn bound(declaration: &str, supplied: Value) -> Result<Value, String> {
    resolve(declaration, supplied).map(|context| context["params"].clone())
}

fn error(declaration: &str, supplied: Value) -> String {
    match resolve(declaration, supplied) {
        Err(message) => message,
        Ok(context) => panic!("admitted {context}"),
    }
}

#[test]
fn every_type_accepts_its_value_and_rejects_the_others() -> TestResult {
    let cases = [
        ("string", json!("hello"), json!(1)),
        ("integer", json!(7), json!(7.5)),
        ("number", json!(7.5), json!("7.5")),
        ("boolean", json!(true), json!("true")),
        ("list", json!([1, "a"]), json!({})),
        ("object", json!({"k": 1}), json!([])),
    ];
    for (kind, good, bad) in cases {
        let declaration = format!("  v: {{type: {kind}}}\n");
        assert_eq!(bound(&declaration, json!({"v": good}))?, json!({"v": good}));
        assert_eq!(error(&declaration, json!({"v": bad})), format!("input v must be a {kind}"));
    }
    assert_eq!(bound("  v: {type: number}\n", json!({"v": 3}))?, json!({"v": 3}));
    Ok(())
}

#[test]
fn string_length_limits_hold_at_and_beyond_the_edge() -> TestResult {
    let decl = "  v: {type: string, min_length: 2, max_length: 4}\n";
    for ok in ["ab", "abcd", "éééé"] {
        assert_eq!(bound(decl, json!({"v": ok}))?, json!({"v": ok}));
    }
    assert_eq!(error(decl, json!({"v": "a"})), "input v is shorter than min_length");
    assert_eq!(error(decl, json!({"v": "abcde"})), "input v is longer than max_length");
    Ok(())
}

#[test]
fn list_and_object_sizes_are_limited() -> TestResult {
    let list = "  v: {type: list, min_length: 1, max_length: 2}\n";
    assert_eq!(bound(list, json!({"v": [1, 2]}))?, json!({"v": [1, 2]}));
    assert_eq!(error(list, json!({"v": []})), "input v is shorter than min_length");
    assert_eq!(error(list, json!({"v": [1, 2, 3]})), "input v is longer than max_length");
    let object = "  v: {type: object, max_length: 1}\n";
    assert_eq!(bound(object, json!({"v": {"a": 1}}))?, json!({"v": {"a": 1}}));
    assert_eq!(error(object, json!({"v": {"a": 1, "b": 2}})), "input v is longer than max_length");
    Ok(())
}

#[test]
fn numeric_ranges_hold_at_and_beyond_the_edge() -> TestResult {
    let int = "  v: {type: integer, min: -3, max: 5}\n";
    for ok in [-3, 0, 5] {
        assert_eq!(bound(int, json!({"v": ok}))?, json!({"v": ok}));
    }
    assert_eq!(error(int, json!({"v": -4})), "input v is below min");
    assert_eq!(error(int, json!({"v": 6})), "input v is above max");
    let num = "  v: {type: number, min: 0.5, max: 1.5}\n";
    for ok in [json!(0.5), json!(1), json!(1.5)] {
        assert_eq!(bound(num, json!({"v": ok}))?, json!({"v": ok}));
    }
    assert_eq!(error(num, json!({"v": 0.49})), "input v is below min");
    assert_eq!(error(num, json!({"v": 1.51})), "input v is above max");
    Ok(())
}

#[test]
fn allowed_values_are_enforced_without_echoing_the_value() -> TestResult {
    let decl = "  mode: {type: string, allowed: [fast, slow]}\n";
    assert_eq!(bound(decl, json!({"mode": "fast"}))?, json!({"mode": "fast"}));
    let message = error(decl, json!({"mode": "secret-token"}));
    assert_eq!(message, "input mode is not one of the allowed values");
    let wrong_type = error(decl, json!({"mode": 99123}));
    assert!(!wrong_type.contains("99123"));
    Ok(())
}

#[test]
fn defaults_apply_and_explicit_values_win() -> TestResult {
    let decl = "  n: {type: integer, default: 4}\n  o: {type: string, required: false}\n";
    assert_eq!(bound(decl, json!({}))?, json!({"n": 4}));
    assert_eq!(bound(decl, json!({"n": 9, "o": "x"}))?, json!({"n": 9, "o": "x"}));
    let context = resolve(decl, json!({"n": 9}))?;
    assert!(context.get("inputs").is_none());
    assert!(context["params"].get(KEY).is_none());
    Ok(())
}

#[test]
fn unknown_missing_and_malformed_inputs_are_rejected() {
    let decl = "  n: {type: integer}\n";
    assert_eq!(error(decl, json!({})), "missing input n");
    assert_eq!(error(decl, json!({"n": 1, "extra": 2})), "unknown input extra");
    assert_eq!(error(decl, json!({"n": "1"})), "input n must be a integer");
    let checked = yaml::load(&doc(decl)).map(|c| inputs::resolve(c.graph(), json!({"inputs": [1]})));
    assert_eq!(checked, Ok(Err("inputs must be an object".to_owned())));
    let clash = yaml::load(&doc(decl)).map(|c| {
        inputs::resolve(c.graph(), json!({"inputs": {"n": 1}, "params": {"n": 2}}))
    });
    assert_eq!(clash, Ok(Err("input n conflicts with a caller params key".to_owned())));
}

#[test]
fn bad_declarations_fail_with_source_locations() {
    assert_eq!(rejected("  v: {type: text}\n"), "type must be string, integer, number, boolean, list or object@2:6");
    assert_eq!(rejected("  v: {type: string, min: 1}\n"), "min and max apply to integer and number@2:6");
    assert_eq!(rejected("  v: {type: integer, min: 1.5}\n"), "min must be a integer@2:6");
    assert_eq!(rejected("  v: {type: integer, min: 5, max: 2}\n"), "min exceeds max@2:6");
    assert_eq!(rejected("  v: {type: string, min_length: 3, max_length: 2}\n"), "min_length exceeds max_length@2:6");
    assert_eq!(rejected("  v: {type: integer, required: true, default: 1}\n"), "a required input cannot have a default@2:6");
    assert_eq!(rejected("  v: {type: integer, default: 9, max: 3}\n"), "default is above max@2:6");
    assert_eq!(rejected("  v: {type: integer, allowed: [1, x]}\n"), "allowed values must be of type integer@2:6");
    assert_eq!(rejected("  bad-name: {type: integer}\n"), "input names are identifiers of at most 64 bytes@2:13");
    assert_eq!(rejected("  v: {type: integer, color: 1}\n"), "unknown input key color@2:6");
    let clash = yaml::load("inputs: {a: {type: string}}\nparams: {a: 1}\nnodes: {only: {step: noop}}\n");
    assert_eq!(clash.err().map(|e| e.message), Some("input name collides with a params key".to_owned()));
    let reserved = yaml::load("params: {\"$inputs\": 1}\nnodes: {only: {step: noop}}\n");
    assert!(reserved.is_err());
}

#[test]
fn documents_without_inputs_keep_their_digest_and_context() -> TestResult {
    let plain = yaml::load("nodes: {only: {step: noop}}\n")?;
    let empty = yaml::load("inputs: {}\nnodes: {only: {step: noop}}\n")?;
    assert_eq!(plain.digest(), empty.digest());
    assert_eq!(
        inputs::resolve(plain.graph(), json!({"inputs": {"x": 1}}))?,
        json!({"inputs": {"x": 1}, "params": {}, "env": {}})
    );
    let declared = yaml::load(&doc("  n: {type: integer}\n"))?;
    assert_ne!(plain.digest(), declared.digest());
    Ok(())
}

const RUN: &str = r#"inputs:
  count: {type: integer, min: 1, max: 10}
  label: {type: string, default: item}
nodes:
  double:
    step: noop
    next: done
    config: {value: "${{ params.count * 2 }}"}
  done:
    step: noop
    config: {value: "${{ params.label }}"}
"#;

fn execute(context: Value) -> Result<(Vec<String>, Value, Value), Box<dyn std::error::Error>> {
    let checked = yaml::load(RUN)?;
    let mut state = start(yaml::load(RUN)?);
    let first = Event::Started {
        context: Rc::new(context),
        entry: None,
        execution: 0,
        max_executions: 32,
    };
    let mut queue = VecDeque::from([first]);
    let (mut log, mut ran, mut out) = (Vec::new(), Vec::new(), Out::default());
    for _ in 0..128 {
        let Some(event) = queue.pop_front() else { break };
        (state, out) = apply(state, event, out);
        assert!(state.errors().is_empty(), "{:?}", state.errors());
        log.append(&mut out.records);
        for command in out.commands.drain(..) {
            step(command, &mut queue, &mut ran, &checked)?;
        }
    }
    let restored = replay(checked, &log)?;
    assert!(state.snapshot()? == restored.snapshot()?);
    let output = |index: u32| -> Result<Value, Box<dyn std::error::Error>> {
        let found = state.result(scarlett_flow::ids::NodeId::new(index));
        Ok(found.ok_or("missing result")?.output.as_ref().to_owned())
    };
    Ok((ran, output(0)?, output(1)?))
}

fn step(
    command: Command,
    queue: &mut VecDeque<Event>,
    ran: &mut Vec<String>,
    checked: &scarlett_flow::CheckedGraph,
) -> TestResult {
    match command {
        Command::Admit { firing, attempt } => queue.push_back(Event::Admitted {
            firing,
            attempt,
            decision: Admission::Admit,
        }),
        Command::Acquire(scope) => queue.push_back(Event::Acquired(scope)),
        Command::Release(_) => (),
        Command::Start { firing, attempt, node, config, .. } => {
            let name = &checked.graph().nodes[usize::try_from(node.get())?].name;
            ran.push(name.clone());
            queue.push_back(Event::StepStarted { firing, attempt });
            let mut outcome = Outcome::new(Status::Success, Value::Null);
            outcome.output = config;
            queue.push_back(Event::Finished { firing, attempt, outcome });
        }
        Command::Resolve { firing, attempt, groups, .. } => {
            let choices = groups
                .into_iter()
                .map(|g| Choice {
                    group: g.group,
                    edge: g.candidates.first().map(|c| c.edge),
                    blocked: false,
                    draw: None,
                    reason: None,
                })
                .collect();
            queue.push_back(Event::Routed { firing, attempt, choices });
        }
        Command::Finish { status, .. } => assert_eq!(status, RunStatus::Success),
        other => return Err(format!("unexpected {other:?}").into()),
    }
    Ok(())
}

#[test]
fn steps_compute_from_bound_inputs_and_replay_equal() -> TestResult {
    let checked = yaml::load(RUN)?;
    let context = inputs::resolve(checked.graph(), json!({"inputs": {"count": 4}}))?;
    let (ran, doubled, output) = execute(context)?;
    assert_eq!(ran, ["double", "done"]);
    assert_eq!(doubled, json!({"value": 8}));
    assert_eq!(output, json!({"value": "item"}));
    let context = inputs::resolve(checked.graph(), json!({"inputs": {"count": 4, "label": "z"}}))?;
    let (_, _, output) = execute(context)?;
    assert_eq!(output, json!({"value": "z"}));
    Ok(())
}
