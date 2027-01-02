use scarlett_flow::yaml;

fn workflow(nodes: &str) -> String {
    format!("scopes: {{A: {{parent: root}}, B: {{parent: root}}}}\nnodes:\n{nodes}")
}

fn missing_consent(source: &str, target: &str) {
    let Err(error) = yaml::parse(source) else {
        panic!("parse admitted {target} without consent");
    };
    assert!(error.message.contains("fresh_workspace"), "{error}");
    let prefix = format!("  {target}:");
    assert!(
        source
            .lines()
            .nth(error.line - 1)
            .is_some_and(|line| line.starts_with(&prefix)),
        "expected consent error at {target}: {error}"
    );
    let Err(error) = yaml::load(source) else {
        panic!("admitted {target} without consent");
    };
    assert!(error.message.contains("fresh_workspace"), "{error}");
    let prefix = format!("  {target}:");
    assert!(
        source
            .lines()
            .nth(error.line - 1)
            .is_some_and(|line| line.starts_with(&prefix)),
        "expected consent error at {target}: {error}"
    );
}

#[test]
fn parse_rejects_reentry_without_fresh_workspace_but_load_accepts_with_it() {
    let source = workflow(
        "  start: {step: noop, scope: A, next: away}
  away: {step: noop, scope: B, next: resume}
  resume: {step: noop, scope: A, next: finish}
  finish: {step: noop, scope: A}
",
    );
    assert!(yaml::parse(&source).is_err());
    assert!(yaml::load(&source).is_err());
    let accepted = source.replace("next: finish", "next: finish, fresh_workspace: true");
    yaml::parse(&accepted).unwrap_or_else(|error| panic!("{error}"));
    yaml::load(&accepted).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn first_return_requires_consent_but_adjacent_nodes_do_not() {
    let source = workflow(
        "  start: {step: noop, scope: A, next: away}
  away: {step: noop, scope: B, next: resume}
  resume: {step: noop, scope: A, next: finish}
  finish: {step: noop, scope: A}
",
    );
    missing_consent(&source, "resume");
    let accepted = source.replace("next: finish", "next: finish, fresh_workspace: true");
    let checked = yaml::load(&accepted).unwrap_or_else(|error| panic!("{error}"));
    assert!(
        checked
            .warnings()
            .iter()
            .any(|issue| issue.code == "ScopeReentry")
    );
}

#[test]
fn consent_on_departure_or_on_a_later_node_does_not_cover_a_return() {
    let source = workflow(
        "  start: {step: noop, scope: A, next: away, fresh_workspace: true}
  away: {step: noop, scope: B, next: resume, fresh_workspace: true}
  resume: {step: noop, scope: A, next: finish, fresh_workspace: false}
  finish: {step: noop, scope: A, fresh_workspace: true}
",
    );
    missing_consent(&source, "resume");
}

#[test]
fn each_alternative_first_return_needs_consent_even_after_a_detour() {
    let source = workflow(
        "  start: {step: noop, scope: A, next: choose}
  choose:
    step: noop
    scope: B
    select:
      - {to: direct, when: \"${{ status == 'success' }}\"}
      - {to: detour}
  direct: {step: noop, scope: A, fresh_workspace: true}
  detour: {step: noop, next: indirect}
  indirect: {step: noop, scope: A}
",
    );
    missing_consent(&source, "indirect");
    let accepted = source.replace("indirect: {", "indirect: {fresh_workspace: true, ");
    yaml::load(&accepted).unwrap_or_else(|error| panic!("{error}"));
    let other = accepted.replace(
        "  direct: {step: noop, scope: A, fresh_workspace: true}",
        "  direct: {step: noop, scope: A}",
    );
    missing_consent(&other, "direct");
}

#[test]
fn parallel_returns_require_individual_consent_but_unrelated_siblings_do_not() {
    let source = workflow(
        "  start: {step: noop, scope: A, parallel: [outside, sibling]}
  sibling: {step: noop, scope: A}
  outside: {step: noop, scope: B, parallel: [left, right]}
  left: {step: noop, scope: A, fresh_workspace: true}
  right: {step: noop, scope: A}
",
    );
    missing_consent(&source, "right");
    let accepted = source.replace("right: {", "right: {fresh_workspace: true, ");
    yaml::load(&accepted).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn loopback_can_reenter_both_scopes_including_the_entry() {
    let source = workflow(
        "  head: {step: noop, scope: A, join: any, budget: {max_firings: 2}, next: body}
  body: {step: noop, scope: B, budget: {max_firings: 2}, next: {to: head, back: true}}
",
    );
    let head = source.replace("head: {", "head: {fresh_workspace: true, ");
    let body = source.replace("body: {", "body: {fresh_workspace: true, ");
    missing_consent(&body, "head");
    missing_consent(&head, "body");
    let accepted = head.replace("body: {", "body: {fresh_workspace: true, ");
    yaml::load(&accepted).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn malformed_scopes_and_non_boolean_consent_fail_even_in_parse() {
    for source in [
        "scopes: {A: {parent: missing}}\nnodes: {start: {step: noop, scope: A}}",
        "scopes: {A: {parent: B}, B: {parent: A}}\nnodes: {start: {step: noop, scope: A}}",
        "scopes: {A: {parent: 1}}\nnodes: {start: {step: noop, scope: A}}",
        "nodes: {start: {step: noop, scope: missing}}",
        "nodes: {start: {step: noop, fresh_workspace: 'true'}}",
    ] {
        assert!(yaml::parse(source).is_err(), "{source}");
        assert!(yaml::load(source).is_err(), "{source}");
    }
}
