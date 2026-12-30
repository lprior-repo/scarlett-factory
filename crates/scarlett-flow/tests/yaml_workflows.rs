use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::graph::{EdgeId, Join, NodeId, Permission, Rule, ScopeId};
use scarlett_flow::{Command, Event, Out, apply, expr, start, yaml, yaml_guard};
use serde_json::json;
use std::collections::VecDeque;
use std::rc::Rc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn expression(actual: Option<&str>, expected: &str) -> TestResult {
    assert_eq!(
        expr::parse(actual.ok_or("missing expression")?)?,
        expr::parse(expected)?
    );
    Ok(())
}

fn rejected(source: &str) -> yaml_guard::Error {
    match yaml::load(source) {
        Err(error) => error,
        Ok(_) => panic!("unexpectedly admitted workflow: {source}"),
    }
}

#[test]
fn verified_change_preserves_node_order_loop_rules_and_terminal_finish() -> TestResult {
    let checked = yaml::load(
        r#"name: verified-change
finish: review
nodes:
  implement:
    run: ./implement.sh
    next: verify
  verify:
    join: any
    budget: {max_firings: 3, timeout: 10m}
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
"#,
    )?;
    let graph = checked.graph();
    assert!(graph.nodes.iter().map(|node| node.name.as_str()).eq([
        "implement",
        "verify",
        "review",
        "report_failure",
    ]));
    assert_eq!(graph.entries, [NodeId::new(0)]);
    assert_eq!(graph.finish, Some(NodeId::new(2)));
    let verify = &graph.nodes[1];
    assert_eq!(verify.kind, "process");
    assert_eq!(verify.config["command"], "./verify.sh");
    assert_eq!(verify.join, Join::Any);
    assert_eq!(verify.max_firings, 3);
    assert_eq!(verify.timeout_ms, Some(600_000));
    let [group] = verify.groups.as_slice() else {
        return Err("expected a single verification choice".into());
    };
    let [tier] = group.tiers.as_slice() else {
        return Err("expected a single ordered tier".into());
    };
    assert_eq!(tier.rule, Rule::First);
    assert_eq!(tier.edges, [EdgeId::new(1), EdgeId::new(2), EdgeId::new(3)]);
    let [initial, success, retry, fallback] = graph.edges.as_slice() else {
        return Err("expected the initial edge and three verification arms".into());
    };
    assert_eq!(initial.to, NodeId::new(1));
    expression(success.when.as_deref(), "status == 'success'")?;
    assert_eq!(success.to, NodeId::new(2));
    expression(retry.when.as_deref(), "generation < 2")?;
    assert!(retry.back && !retry.restart);
    assert_eq!(retry.to, NodeId::new(1));
    assert!(fallback.when.is_none());
    assert_eq!(fallback.to, NodeId::new(3));
    assert!(graph.nodes[2].groups.is_empty() && graph.nodes[3].groups.is_empty());
    Ok(())
}

#[test]
fn parallel_branches_and_tiered_choices_keep_distinct_routing_groups() -> TestResult {
    let checked = yaml::load(
        r#"nodes:
  split:
    run: split
    parallel:
      - audit
      - to: archive
        map: ${{ output.jobs }}
      - select:
          policy: tiers
          fallthrough: error
          tiers:
            - rule: highest_weight
              arms:
                - {to: fast, weight: 5, when: "${{ input.fast }}"}
                - {to: slow, weight: 2, when: "${{ input.slow }}"}
            - rule: lowest_rank
              arms:
                - {to: reserve, rank: 4}
                - {to: remote, rank: "${{ input.rank }}"}
  audit: {run: audit}
  archive: {run: archive}
  fast: {run: fast}
  slow: {run: slow}
  reserve: {run: reserve}
  remote: {run: remote}
"#,
    )?;
    let graph = checked.graph();
    let [audit, archive, choice] = graph.nodes[0].groups.as_slice() else {
        return Err("parallel must issue three independent choices".into());
    };
    assert_eq!(audit.tiers[0].edges, [EdgeId::new(0)]);
    assert_eq!(archive.tiers[0].edges, [EdgeId::new(1)]);
    assert_eq!(graph.edges[0].to, NodeId::new(1));
    assert_eq!(graph.edges[1].to, NodeId::new(2));
    expression(graph.edges[1].map.as_deref(), "output.jobs")?;
    assert!(!audit.fallthrough_error && !archive.fallthrough_error);
    assert!(choice.fallthrough_error);
    let [weighted, ranked] = choice.tiers.as_slice() else {
        return Err("expected weighted tier and rank fallback".into());
    };
    assert_eq!(weighted.rule, Rule::HighestWeight);
    assert_eq!(weighted.edges, [EdgeId::new(2), EdgeId::new(3)]);
    assert_eq!((graph.edges[2].weight, graph.edges[3].weight), (5, 2));
    assert_eq!(ranked.rule, Rule::LowestRank);
    assert_eq!(ranked.edges, [EdgeId::new(4), EdgeId::new(5)]);
    expression(graph.edges[4].rank.as_deref(), "4")?;
    expression(graph.edges[5].rank.as_deref(), "input.rank")
}

#[test]
fn restart_only_target_is_not_an_implicit_entry() -> TestResult {
    let checked = yaml::load(
        "nodes:\n  later: {run: resume}\n  now: {run: start, next: {to: later, restart: true}}\n",
    )?;
    let graph = checked.graph();
    assert_eq!(graph.entries, [NodeId::new(1)]);
    let edge = &graph.edges[0];
    assert!(edge.restart && !edge.back);
    assert_eq!((edge.from, edge.to), (NodeId::new(1), NodeId::new(0)));
    Ok(())
}

#[test]
fn fanout_requires_a_reachable_region_exit() -> TestResult {
    let source = r#"nodes:
  each:
    step: noop
    for_each:
      items: ${{ input.items }}
      max_parallel: 2
      until: collect
      fail_fast: true
    next: work
  work:
    step: noop
    config: {item: "${{ item }}", position: "${{ index }}"}
    next: collect
  collect: {step: noop}
"#;
    let checked = yaml::load(source)?;
    let fan = checked.graph().nodes[0]
        .fanout
        .as_ref()
        .ok_or("missing fanout")?;
    expression(Some(&fan.items), "input.items")?;
    assert_eq!(fan.until, Some(NodeId::new(2)));
    assert_eq!(fan.max_parallel, 2);
    assert!(fan.fail_fast);
    rejected(&source.replace("    next: collect\n", ""));
    Ok(())
}

#[test]
fn scoped_cleanup_and_dynamic_retry_policy_reach_the_checked_graph() -> TestResult {
    let checked = yaml::load(
        r#"scopes: {deploy: {parent: root}}
nodes:
  prepare:
    run: prepare
    next: dynamic
  dynamic:
    scope: deploy
    fresh_workspace: true
    run: {command: deploy, cwd: work}
    splice: replace_own
    cancel_group: release
    tolerates_failure: true
    retry:
      attempts: 3
      delay: 2s
      factor: 3
      max: 2m
      classes: [network, busy]
      accept_partial: true
      on_failure: false
      jitter: false
    next: cleanup
  cleanup:
    scope: deploy
    run: cleanup
    run_on_cancel: true
    if: ${{ scope_cancelled }}
"#,
    )?;
    let graph = checked.graph();
    let dynamic = &graph.nodes[1];
    let scope = &graph.scopes[dynamic.scope.as_usize()];
    assert_eq!(scope.name, "deploy");
    assert_eq!(scope.parent, Some(ScopeId::new(0)));
    assert_eq!(dynamic.config["cwd"], "work");
    assert_eq!(dynamic.cancel_group.as_deref(), Some("release"));
    assert!(dynamic.tolerates_failure);
    assert_eq!(dynamic.splice, Permission::ReplaceOwn);
    let retry = &dynamic.retry;
    assert_eq!(retry.attempts, 3);
    assert_eq!(
        (retry.initial_ms, retry.factor, retry.max_ms),
        (2_000, 3, 120_000)
    );
    assert_eq!(retry.classes, ["network", "busy"]);
    assert!(retry.accept_partial && retry.on_timeout && !retry.on_failure && !retry.jitter);
    let cleanup = &graph.nodes[2];
    assert_eq!(cleanup.scope, dynamic.scope);
    assert!(cleanup.run_on_cancel);
    expression(cleanup.condition.as_deref(), "scope_cancelled")
}

#[test]
fn malformed_and_duplicate_yaml_report_the_original_source_position() {
    let malformed = rejected("nodes:\n  first:\n    run: ]\n");
    assert_eq!(malformed.line, 3);
    let duplicate = rejected("nodes:\n  first:\n    run: first\n    run: second\n");
    assert!(duplicate.message.contains("duplicate"));
    assert_eq!((duplicate.line, duplicate.column), (4, 5));
    let nested = rejected("nodes:\n  first:\n    step: noop\n    config: {a: 1, a: 2}\n");
    assert!(nested.message.contains("duplicate"));
    assert_eq!((nested.line, nested.column), (4, 20));
}

#[test]
fn unknown_references_and_expressions_point_to_the_offending_node() {
    let missing = rejected("nodes:\n  ok: {step: noop}\n  bad: {run: work, next: missing}\n");
    assert!(missing.message.contains("missing"));
    assert_eq!(missing.line, 3);
    let finish = rejected("name: example\nfinish: absent\nnodes: {ok: {step: noop}}\n");
    assert_eq!((finish.line, finish.column), (2, 9));
    for fields in [
        r#"step: noop, if: "${{ status == }}""#,
        r#"step: noop, config: {inner: [{value: "${{ github.event }}"}]}"#,
        r#"run: go, next: {to: ok, map: "${{ output[ }}"}"#,
    ] {
        let error = rejected(&format!(
            "nodes:\n  ok: {{step: noop}}\n  bad: {{{fields}}}\n"
        ));
        assert_eq!(error.line, 3, "{fields}: {error}");
    }
}

#[test]
fn unknown_settings_and_invalid_nested_types_are_not_ignored() {
    for fields in [
        "run: task, mystery: true",
        "run: task, step: noop",
        "run: task, fresh_workspace: 'true'",
        "run: task, budget: {max_firings: nope}",
        "run: task, budget: {timeout: 18446744073709551615d}",
        "run: task, retry: {max_attempts: 3}",
        "run: task, retry: {attempts: 2, classes: [network, 1]}",
        "run: task, retry: {initial: 1s, delay: 2s}",
        "run: task, for_each: {items: [1], max_parallel: 0}",
        "run: task, next: {to: sink, restart: 'false'}",
        "run: task, next: {to: sink, typo: true}",
        "run: task, next: sink, parallel: [sink]",
        "run: task, select: [{to: sink}, {to: sink, when: true}]",
        "step: process, config: {command: 42}",
        "step: model, config: {prompt: valid, mystery: value}",
        "step: judge, config: {commit: HEAD}",
        "step: judge, config: {commit: '${{ input.head }}', base: main}",
        "step: judge, config: {commit: '${{ input.head }}', command: true}",
        "step: judge, config: {commit: '${{ input.head }}', prompt: approve}",
        "step: noop, config: [wrong]",
    ] {
        let error = rejected(&format!(
            "nodes:\n  sink: {{step: noop}}\n  bad: {{{fields}}}\n"
        ));
        assert_eq!(error.line, 3, "{fields}: {error}");
    }
}

#[test]
fn admitted_steps_run_in_route_order_and_publish_mapped_output() -> TestResult {
    let checked = yaml::load(
        r#"finish: sink
nodes:
  sink:
    step: noop
    config: {received: "${{ input }}"}
  source:
    step: noop
    config:
      z: {value: "${{ input.value }}", flags: [true, null]}
      a: discarded
    next: {to: sink, map: "${{ output.z }}"}
"#,
    )?;
    let source = NodeId::new(1);
    let sink = NodeId::new(0);
    let settings = checked.graph().nodes[source.as_usize()]
        .config
        .as_object()
        .ok_or("missing source settings")?;
    assert!(settings.keys().map(String::as_str).eq(["z", "a"]));
    let mut state = start(checked);
    let mut events = VecDeque::from([Event::Started {
        context: Rc::new(json!({"input": {"value": 42}})),
        entry: None,
        execution: 0,
        max_executions: 1,
    }]);
    let mut out = Out::default();
    let mut admitted = false;
    let mut pending = None;
    let mut order = [source, sink].into_iter();
    let mut finished = false;
    while let Some(event) = events.pop_front() {
        assert!(!finished);
        (state, out) = apply(state, event, out);
        assert!(state.errors().is_empty(), "{:?}", state.errors());
        for command in out.commands.drain(..) {
            match command {
                Command::Admit { firing, attempt } => {
                    assert_eq!(firing.is_some(), admitted);
                    assert!(pending.is_none());
                    admitted = true;
                    pending = firing.map(|id| (id, attempt));
                    events.push_back(Event::Admitted {
                        firing,
                        attempt,
                        decision: Admission::Admit,
                    });
                }
                Command::Acquire(scope) => events.push_back(Event::Acquired(scope)),
                Command::Release(_) => {}
                Command::Start {
                    firing,
                    attempt,
                    node,
                    config,
                    ..
                } => {
                    assert_eq!(pending.take(), Some((firing, attempt)));
                    assert_eq!(order.next(), Some(node));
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
                    status,
                    restart,
                    never_ran,
                } => {
                    assert!(!finished && restart.is_none() && never_ran.is_empty());
                    assert_eq!(status, RunStatus::Success);
                    finished = true;
                }
                other => return Err(format!("unexpected command {other:?}").into()),
            }
        }
    }
    assert!(finished && state.finished() && pending.is_none());
    assert_eq!(order.next(), None);
    assert_eq!(
        state
            .result(sink)
            .ok_or("missing sink output")?
            .output
            .as_ref(),
        &json!({"received": {"value": 42, "flags": [true, null]}})
    );
    Ok(())
}
