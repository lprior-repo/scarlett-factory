use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId};
use scarlett_flow::engine::{Rules, Admission, Choice, ErrorKind, Outcome, RunStatus, Status};
use scarlett_flow::{Command, Event, Out, Record, apply, replay, start, yaml};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::rc::Rc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Run {
    started: Vec<(String, Value)>,
    status: RunStatus,
    errors: usize,
    kinds: Vec<ErrorKind>,
}

fn execute(source: &str, input: Value) -> Result<Run, Box<dyn std::error::Error>> {
    run_checked(yaml::load(source)?, json!({"input": input}))
}

fn run_checked(
    checked: scarlett_flow::CheckedGraph,
    context: Value,
) -> Result<Run, Box<dyn std::error::Error>> {
    run_under(Rules::newest(), checked, context)
}

fn run_under(
    rules: Rules,
    checked: scarlett_flow::CheckedGraph,
    context: Value,
) -> Result<Run, Box<dyn std::error::Error>> {
    let mut state = start(checked.clone());
    let mut events = VecDeque::from([Event::started(
        rules,
        Rc::new(context),
        None,
        1,
        1,
    )]);
    let mut out = Out::default();
    let mut log: Vec<Record> = Vec::new();
    let mut started = Vec::new();
    while let Some(event) = events.pop_front() {
        (state, out) = apply(state, event, out);
        log.append(&mut out.records);
        for command in out.commands.drain(..) {
            match command {
                Command::Admit { firing, attempt } => events.push_back(Event::Admitted {
                    firing,
                    attempt,
                    decision: Admission::Admit,
                }),
                Command::Acquire(scope) => events.push_back(Event::Acquired(scope)),
                Command::Release(_) | Command::Finish { .. } => {}
                Command::Start {
                    firing,
                    node,
                    attempt,
                    config,
                    ..
                } => {
                    let name = state.live().graph().nodes[node.as_usize()].name.clone();
                    started.push((name, (*config).clone()));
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
                other => return Err(format!("unexpected command {other:?}").into()),
            }
        }
    }
    let replayed = replay(checked, &log).map_err(|error| format!("replay: {error:?}"))?;
    assert_eq!(state.snapshot()?, replayed.snapshot()?);
    Ok(Run {
        started,
        status: state.status(),
        errors: state.errors().len(),
        kinds: state.errors().to_vec(),
    })
}


fn rejection(source: &str) -> Result<String, Box<dyn std::error::Error>> {
    match yaml::load(source) {
        Ok(_) => Err("workflow was admitted".into()),
        Err(error) => Ok(error.to_string()),
    }
}

const FANOUT_IN_LOOP: &str = r#"entry: head
finish: done
nodes:
  head: {step: noop, join: any, budget: {max_firings: 2}, next: each}
  each:
    step: noop
    budget: {max_firings: 2}
    for_each: {items: "${{ input }}", parallel: true, until: gather}
    next: gather
  gather:
    step: noop
    join: all
    budget: {max_firings: 2}
    select:
      - when: ${{ generation < 1 }}
        to: head
        back: true
      - to: done
  done: {step: noop}
"#;

#[test]
fn parallel_for_each_inside_a_loop_is_rejected() -> TestResult {
    let message = rejection(FANOUT_IN_LOOP)?;
    assert!(message.contains("FanoutInLoop"), "{message}");
    Ok(())
}


const OMITTED_UNTIL: &str = r#"entry: each
finish: sink
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true}
    next: mid
  mid: {step: noop, next: sink}
  sink: {step: noop, join: all}
"#;

const EXPLICIT_UNTIL: &str = r#"entry: each
finish: sink
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    next: mid
  mid: {step: noop, next: sink}
  sink: {step: noop, join: all}
"#;

const PLAIN_LOOP: &str = r#"entry: head
finish: done
nodes:
  head:
    step: noop
    join: any
    budget: {max_firings: 2}
    select:
      - when: ${{ generation < 1 }}
        to: head
        back: true
      - to: done
  done: {step: noop}
"#;

fn hex_digest(source: &str) -> Result<String, Box<dyn std::error::Error>> {
    let digest = yaml::load(source)?.digest();
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[test]
fn neighbouring_valid_graphs_keep_their_digests() -> TestResult {
    assert_eq!(hex_digest(OMITTED_UNTIL)?, "91c827fd57d36b1775964d72e8d0cfea34cd1e0e060f44ca82395906faa8b777");
    assert_eq!(hex_digest(EXPLICIT_UNTIL)?, "acf8ec26754dc8cdc81e9a84203fd14ed52024c8ce4005ae015be710d8704a61");
    assert_eq!(hex_digest(PLAIN_LOOP)?, "0767afdddc94dec0cfa2df03b421574ee661c1da7b5759dccc22f0dac08c06f7");
    Ok(())
}

#[test]
fn omitted_until_defaults_to_finish_when_the_region_is_valid() -> TestResult {
    let run = execute(OMITTED_UNTIL, json!([1, 2]))?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.errors, 0);
    Ok(())
}

#[test]
fn omitted_until_with_unreachable_finish_is_rejected() -> TestResult {
    let source = OMITTED_UNTIL.replace("finish: sink", "finish: other").replace(
        "  sink: {step: noop, join: all}\n",
        "  sink: {step: noop, join: all}\n  other: {step: noop}\n",
    );
    let message = rejection(&source)?;
    assert!(message.contains("InvalidRegion"), "{message}");
    Ok(())
}

#[test]
fn omitted_until_with_finish_on_the_fanout_itself_is_rejected() -> TestResult {
    let source = OMITTED_UNTIL.replace("finish: sink", "finish: each");
    let message = rejection(&source)?;
    assert!(message.contains("InvalidRegion"), "{message}");
    Ok(())
}

const OUTSIDE_INPUT_IN_LOOP: &str = r#"entries: [head, side]
nodes:
  side: {step: noop, next: body}
  head: {step: noop, join: any, budget: {max_firings: 2}, next: body}
  body:
    step: noop
    join: all
    budget: {max_firings: 2}
    select:
      - when: ${{ generation < 1 }}
        to: head
        back: true
      - to: done
  done: {step: noop}
"#;

#[test]
fn join_all_inside_a_loop_with_an_outside_input_is_flagged() -> TestResult {
    let checked = yaml::load(OUTSIDE_INPUT_IN_LOOP)?;
    let flagged: Vec<(&str, Option<u32>)> = checked
        .warnings()
        .iter()
        .map(|issue| (issue.code, issue.node.map(|node| node.get())))
        .collect();
    assert_eq!(flagged, vec![("LoopOutsideJoin", Some(2))]);
    Ok(())
}

#[test]
fn hand_built_graph_with_a_fanout_in_a_loop_still_passes_the_plain_check() -> TestResult {
    let mut head = Node::new("head");
    head.join = Join::Any;
    head.max_firings = 2;
    head.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut each = Node::new("each");
    each.max_firings = 2;
    each.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: Some(NodeId::new(2)),
        max_parallel: 2,
        fail_fast: false,
    });
    each.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut gather = Node::new("gather");
    gather.max_firings = 2;
    gather.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut back = Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(0));
    back.back = true;
    let graph = Graph {
        nodes: vec![head, each, gather],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
            back,
        ],
        entries: vec![NodeId::new(0)],
        scopes: vec![Default::default()],
        ..Graph::default()
    };
    scarlett_flow::check(graph).map_err(|issues| format!("{issues:?}"))?;
    Ok(())
}

const EMPTY_CHAIN: &str = r#"entry: each
finish: final
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    config: {v: "${{ item }}"}
    next: sink
  sink:
    step: noop
    join: all
    config: {received: "${{ input }}"}
    next: final
  final:
    step: noop
    config: {after: "${{ input.received }}"}
"#;

fn names(run: &Run) -> Vec<&str> {
    run.started.iter().map(|(name, _)| name.as_str()).collect()
}

#[test]
fn empty_list_gives_success_with_empty_output_and_the_next_step_runs() -> TestResult {
    let run = execute(EMPTY_CHAIN, json!([]))?;
    assert_eq!(run.errors, 0);
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(
        run.started,
        vec![
            ("sink".to_owned(), json!({"received": []})),
            ("final".to_owned(), json!({"after": []})),
        ]
    );
    Ok(())
}

fn shared_exit(join: &str) -> String {
    format!(
        r#"entries: [each, side]
finish: sink
nodes:
  side: {{step: noop, config: {{s: 1}}, next: sink}}
  each:
    step: noop
    for_each: {{items: "${{{{ input }}}}", parallel: true, until: sink}}
    config: {{v: "${{{{ item }}}}"}}
    next: sink
  sink:
    step: noop
    join: {join}
    config: {{received: "${{{{ input }}}}"}}
"#
    )
}

#[test]
fn empty_list_does_not_stall_an_exit_that_also_has_an_outside_input() -> TestResult {
    for join in ["all", "any"] {
        let run = execute(&shared_exit(join), json!([]))?;
        assert_eq!(run.errors, 0, "{join}");
        assert_eq!(run.status, RunStatus::Success, "{join}");
        assert_eq!(names(&run).last().copied(), Some("sink"), "{join}");
    }
    Ok(())
}

#[test]
fn non_empty_list_with_an_outside_input_still_waits_for_every_copy() -> TestResult {
    let run = execute(&shared_exit("all"), json!([7, 8]))?;
    assert_eq!(run.errors, 0);
    assert_eq!(run.status, RunStatus::Success);
    let sinks = names(&run).iter().filter(|name| **name == "sink").count();
    assert_eq!(sinks, 1);
    Ok(())
}

const TWO_EDGES: &str = r#"entry: each
finish: sink
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    parallel: [left, right]
  left: {step: noop, next: sink}
  right: {step: noop, next: sink}
  sink:
    step: noop
    join: all
    config: {received: "${{ input }}"}
"#;

#[test]
fn empty_list_with_two_region_edges_into_one_exit_runs_the_exit_once() -> TestResult {
    let run = execute(TWO_EDGES, json!([]))?;
    assert_eq!(run.errors, 0);
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.started, vec![("sink".to_owned(), json!({"received": []}))]);
    Ok(())
}

const TWO_EXITS: &str = r#"entry: each
finish: sink
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    parallel: [left, right]
  left: {step: noop, next: sink}
  right: {step: noop, next: other}
  sink:
    step: noop
    join: all
    config: {received: "${{ input }}"}
  other:
    step: noop
    join: all
    config: {other: "${{ input }}"}
"#;

#[test]
fn a_region_with_two_distinct_exits_is_rejected() -> TestResult {
    let message = rejection(TWO_EXITS)?;
    assert!(message.contains("InvalidRegion"), "{message}");
    Ok(())
}

const FAILURE_ARM: &str = r#"entry: each
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    select:
      - when: failure()
        to: sink
      - to: sink
  sink: {step: noop, join: any}
"#;

const LONE_FAILURE_ARM: &str = r#"entry: each
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    next:
      to: sink
      when: failure()
  sink: {step: noop}
"#;

const MAPPED_EXIT: &str = r#"entry: each
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    next:
      to: sink
      map: "${{ {'tag': 'mapped'} }}"
  sink:
    step: noop
    config: {seen: "${{ input }}", count: "${{ len(inputs) }}"}
"#;

#[test]
fn empty_list_routes_through_the_fan_groups_as_a_success() -> TestResult {
    let run = execute(FAILURE_ARM, json!([]))?;
    assert_eq!(run.errors, 0);
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(names(&run), vec!["sink"]);
    let run = execute(LONE_FAILURE_ARM, json!([]))?;
    assert_eq!(run.errors, 0);
    assert_eq!(run.status, RunStatus::Success);
    assert!(run.started.is_empty(), "{:?}", run.started);
    let run = execute(MAPPED_EXIT, json!([]))?;
    assert_eq!(run.errors, 0);
    assert_eq!(
        run.started,
        vec![("sink".to_owned(), json!({"seen": {"tag": "mapped"}, "count": 0}))]
    );
    Ok(())
}

fn side_first(fan_prefix: usize, side_prefix: usize) -> String {
    let chain = |name: &str, length: usize, target: &str| {
        let mut text = String::new();
        for step in 0..length {
            let next = if step + 1 == length {
                target.to_owned()
            } else {
                format!("{name}{}", step + 1)
            };
            let label = if step == 0 { name.to_owned() } else { format!("{name}{step}") };
            text.push_str(&format!("  {label}: {{step: noop, next: {next}}}\n"));
        }
        text
    };
    format!(
        "entries: [pre, side]\nfinish: sink\nnodes:\n{}{}  each:\n    step: noop\n    for_each: {{items: \"${{{{ run.input }}}}\", parallel: true, until: sink}}\n    next: sink\n  sink:\n    step: noop\n    join: all\n    config: {{received: \"${{{{ input }}}}\", count: \"${{{{ len(inputs) }}}}\"}}\n",
        chain("pre", fan_prefix, "each"),
        chain("side", side_prefix, "sink"),
    )
}

#[test]
fn join_all_exit_of_an_empty_list_does_not_depend_on_arrival_order() -> TestResult {
    for (fan_prefix, side_prefix) in [(3, 1), (1, 3)] {
        let source = side_first(fan_prefix, side_prefix);
        let run = execute(&source, json!([]))?;
        assert_eq!(run.errors, 0, "{fan_prefix}/{side_prefix}");
        assert_eq!(run.status, RunStatus::Success, "{fan_prefix}/{side_prefix}");
        let sinks = names(&run).iter().filter(|name| **name == "sink").count();
        assert_eq!(sinks, 1, "{fan_prefix}/{side_prefix}");
    }
    Ok(())
}

const NESTED_SHARED_EXIT: &str = r#"entry: outer
finish: sink
nodes:
  outer:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    next: inner
  inner:
    step: noop
    for_each: {items: "${{ item }}", parallel: true, until: sink}
    next: sink
  sink:
    step: noop
    join: all
    config: {count: "${{ len(inputs) }}"}
"#;

#[test]
fn nested_fans_with_a_shared_exit_do_not_depend_on_which_inner_list_is_empty() -> TestResult {
    for input in [json!([[], [1]]), json!([[1], []]), json!([[], []])] {
        let run = execute(NESTED_SHARED_EXIT, input.clone())?;
        assert_eq!(run.errors, 0, "{input}");
        assert_eq!(run.status, RunStatus::Success, "{input}");
        let sinks = names(&run).iter().filter(|name| **name == "sink").count();
        assert_eq!(sinks, 1, "{input}");
    }
    Ok(())
}

const GATHER: &str = r#"entry: each
finish: sink
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    config: {value: "${{ item }}"}
    next: sink
  sink:
    step: noop
    join: all
    config:
      count: "${{ len(inputs) }}"
      values: "${{ pluck(inputs, 'value') }}"
      first: "${{ input }}"
"#;

#[test]
fn exit_of_an_empty_list_sees_no_inputs() -> TestResult {
    let run = execute(GATHER, json!([]))?;
    assert_eq!(run.errors, 0);
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(
        run.started,
        vec![("sink".to_owned(), json!({"count": 0, "values": [], "first": []}))]
    );
    let run = execute(GATHER, json!([4, 5]))?;
    assert_eq!(run.status, RunStatus::Success);
    let (_, config) = run.started.last().ok_or("no sink")?;
    assert_eq!(config["count"], json!(2));
    Ok(())
}

const ANY_EXIT: &str = r#"entry: start
finish: sink
nodes:
  start:
    step: noop
    select:
      - when: ${{ true }}
        to: each
      - to: side
  side: {step: noop, next: sink}
  each:
    step: noop
    for_each: {items: "${{ run.input }}", parallel: true, until: sink}
    next: sink
  sink:
    step: noop
    join: any
    config: {received: "${{ input }}"}
"#;

fn quorum_exit(limit: u32, region_edges: &str) -> String {
    format!(
        r#"entry: start
finish: sink
nodes:
  start:
    step: noop
    select:
      - when: ${{{{ true }}}}
        to: each
      - to: side
  side: {{step: noop, next: sink}}
  each:
    step: noop
    for_each: {{items: "${{{{ run.input }}}}", parallel: true, until: sink}}
    {region_edges}
  mid: {{step: noop, next: sink}}
  sink:
    step: noop
    join: {{quorum: {limit}}}
"#
    )
}

#[test]
fn finished_empty_list_satisfies_join_any() -> TestResult {
    let run = execute(ANY_EXIT, json!([]))?;
    assert_eq!(run.errors, 0);
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(names(&run), vec!["start", "sink"]);
    Ok(())
}

#[test]
fn empty_list_counts_once_towards_a_quorum_and_a_shortfall_is_a_typed_error() -> TestResult {
    let reachable = execute(&quorum_exit(1, "parallel: [sink, mid]"), json!([]))?;
    assert_eq!(reachable.errors, 0, "{:?}", reachable.kinds);
    assert_eq!(reachable.status, RunStatus::Success);
    let sinks = names(&reachable).iter().filter(|name| **name == "sink").count();
    assert_eq!(sinks, 1);
    let short = execute(
        &quorum_exit(2, "parallel: [sink, mid]"),
        json!([]),
    );
    let run = short?;
    assert_eq!(run.status, RunStatus::Failed);
    assert!(
        matches!(
            run.kinds.as_slice(),
            [ErrorKind::QuorumUnreachable { needed: 2, available: 1, .. }]
        ),
        "{:?}",
        run.kinds
    );
    Ok(())
}

const NESTED_OMITTED_UNTIL: &str = r#"entry: outer
finish: done
nodes:
  outer:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    next: inner
  inner:
    step: noop
    for_each: {items: "${{ item }}", parallel: true}
    next: sink
  sink: {step: noop, join: all, next: done}
  done: {step: noop}
"#;

#[test]
fn nested_fan_with_omitted_until_that_leaves_the_enclosing_region_is_rejected() -> TestResult {
    let message = rejection(NESTED_OMITTED_UNTIL)?;
    assert!(message.contains("InvalidRegion"), "{message}");
    let fixed = NESTED_OMITTED_UNTIL.replace("parallel: true}\n    next: sink", "parallel: true, until: sink}\n    next: sink");
    yaml::load(&fixed)?;
    Ok(())
}

#[test]
fn stored_runs_under_the_original_rules_keep_their_behaviour_and_replay() -> TestResult {
    let old = run_under(
        Rules::original(),
        yaml::load(QUORUM_SHORTFALL_EXIT)?,
        json!({"input": []}),
    )?;
    assert_eq!(old.kinds, vec![ErrorKind::Expansion]);
    let new = run_under(
        Rules::newest(),
        yaml::load(QUORUM_SHORTFALL_EXIT)?,
        json!({"input": []}),
    )?;
    assert_eq!(new.status, RunStatus::Failed);
    assert!(matches!(
        new.kinds.as_slice(),
        [ErrorKind::QuorumUnreachable { .. }]
    ));
    Ok(())
}

const QUORUM_SHORTFALL_EXIT: &str = r#"entry: start
finish: sink
nodes:
  start:
    step: noop
    select:
      - when: ${{ true }}
        to: each
      - to: side
  side: {step: noop, next: sink}
  each:
    step: noop
    for_each: {items: "${{ run.input }}", parallel: true, until: sink}
    parallel: [sink, mid]
  mid: {step: noop, next: sink}
  sink:
    step: noop
    join: {quorum: 2}
"#;
