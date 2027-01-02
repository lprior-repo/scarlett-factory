use crate::harness::{Script, TestResult, run_with};
use scarlett_flow::engine::{ErrorKind, RunStatus};
use serde_json::{Value, json};

fn pick(condition: &str, context: Value) -> Result<String, Box<dyn std::error::Error>> {
    let source = format!(
        r#"name: route
finish: done
nodes:
  gate:
    step: noop
    select:
      - when: ${{{{ {condition} }}}}
        to: yes
      - to: no
  yes: {{step: noop, next: done}}
  no: {{step: noop, next: done}}
  done: {{step: noop, join: any}}
"#
    );
    let run = run_with(&source, &Script::new(), context)?;
    assert!(run.errors()?.is_empty(), "{condition}: {:?}", run.errors()?);
    Ok(run.order()?[1].to_owned())
}

#[test]
fn condition_operators_match_the_run_api_grammar() -> TestResult {
    let context = json!({"input": {"score": 85, "state": "open", "flag": true, "tags": "alpha,beta", "name": "release-7"}});
    for (condition, expected) in [
        ("input.state == 'open'", "yes"),
        ("input.state != 'open'", "no"),
        ("input.score > 80", "yes"),
        ("input.score < 80", "no"),
        ("input.score >= 85", "yes"),
        ("input.score <= 84", "no"),
        ("input.score > 80 && input.flag", "yes"),
        ("input.score > 90 || input.flag", "yes"),
        ("input.score > 90 || !input.flag", "no"),
        ("contains(input.tags, 'beta')", "yes"),
        ("contains(input.tags, 'gamma')", "no"),
        ("matches(input.name, 'release-[0-9]+')", "yes"),
        ("matches(input.name, '^hotfix')", "no"),
    ] {
        assert_eq!(pick(condition, context.clone())?, expected, "{condition}");
    }
    Ok(())
}

fn weighted(rule: &str, arms: &str) -> String {
    format!(
        r#"name: weighted
finish: done
nodes:
  gate:
    step: noop
    select:
      policy: tiers
      tiers:
        - rule: {rule}
          arms:
{arms}
  a: {{step: noop, next: done}}
  b: {{step: noop, next: done}}
  c: {{step: noop, next: done}}
  done: {{step: noop, join: any}}
"#
    )
}

#[test]
fn highest_weight_selects_the_heaviest_passing_edge() -> TestResult {
    let arms = "            - {to: a, weight: 2}\n            - {to: b, weight: 9}\n            - {to: c, weight: 5, when: \"${{ input.allow_c }}\"}";
    let source = weighted("highest_weight", arms);
    let run = run_with(&source, &Script::new(), json!({"input": {"allow_c": true}}))?;
    assert_eq!(run.order()?, ["gate", "b", "done"]);
    let arms = "            - {to: a, weight: 2}\n            - {to: b, weight: 1}\n            - {to: c, weight: 5, when: \"${{ input.allow_c }}\"}";
    let run = run_with(
        &weighted("highest_weight", arms),
        &Script::new(),
        json!({"input": {"allow_c": true}}),
    )?;
    assert_eq!(run.order()?, ["gate", "c", "done"]);
    let run = run_with(
        &weighted("highest_weight", arms),
        &Script::new(),
        json!({"input": {"allow_c": false}}),
    )?;
    assert_eq!(run.order()?, ["gate", "a", "done"]);
    Ok(())
}

#[test]
fn lowest_rank_selects_the_first_ranked_edge() -> TestResult {
    let arms = "            - {to: a, rank: 3}\n            - {to: b, rank: 1}\n            - {to: c, rank: 2}";
    let run = run_with(&weighted("lowest_rank", arms), &Script::new(), json!({}))?;
    assert_eq!(run.order()?, ["gate", "b", "done"]);
    Ok(())
}

#[test]
fn unmatched_conditions_without_an_unconditional_edge_stop_the_run() -> TestResult {
    let source = r#"name: dead-end
finish: done
nodes:
  gate:
    step: noop
    select:
      - when: ${{ input.go }}
        to: done
  done: {step: noop}
"#;
    let run = run_with(source, &Script::new(), json!({"input": {"go": false}}))?;
    assert_eq!(run.run_status()?, RunStatus::Failed);
    assert!(!run.ran("done")?);
    assert!(run.errors()?.is_empty());
    let strict = source.replace("    select:\n", "    fallthrough: error\n    select:\n");
    let run = run_with(&strict, &Script::new(), json!({"input": {"go": false}}))?;
    assert_eq!(run.run_status()?, RunStatus::Failed);
    assert_eq!(run.errors()?, [ErrorKind::Fallthrough]);
    Ok(())
}

#[test]
fn first_matching_condition_wins_over_a_later_matching_condition() -> TestResult {
    let source = r#"name: ordered
finish: done
nodes:
  gate:
    step: noop
    select:
      - when: ${{ input.n > 1 }}
        to: a
      - when: ${{ input.n > 0 }}
        to: b
      - to: c
  a: {step: noop, next: done}
  b: {step: noop, next: done}
  c: {step: noop, next: done}
  done: {step: noop, join: any}
"#;
    for (n, winner) in [(5, "a"), (1, "b"), (0, "c")] {
        let run = run_with(source, &Script::new(), json!({"input": {"n": n}}))?;
        assert_eq!(run.order()?, ["gate", winner, "done"], "n={n}");
    }
    Ok(())
}
