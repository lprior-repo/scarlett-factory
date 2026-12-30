use serde_json::{Value, json};
use std::error::Error;

fn request(id: &str, classification: &str, yaml: &str) -> Value {
    json!({
        "id": id,
        "family": "yaml",
        "kind": "yaml",
        "input": {
            "yaml": yaml,
            "classification": classification
        }
    })
}

fn cases() -> Vec<Value> {
    vec![
        request(
            "yaml-reference-minimal-step",
            "reference",
            "name: build\nentry: compile\nnodes:\n  compile:\n    run: cargo build\n",
        ),
        request(
            "yaml-reference-step-input-output",
            "reference",
            "name: transform\nnodes:\n  fetch:\n    run: fetch-data\n    next:\n      to: encode\n      map: ${{ output }}\n  encode:\n    step: noop\n    config:\n      data: ${{ token }}\n",
        ),
        request(
            "yaml-reference-conditional-and-routing",
            "reference",
            "name: deploy\nnodes:\n  check:\n    if: ${{ input.ready }}\n    run: check\n    select:\n      - when: ${{ status == 'success' }}\n        to: production\n      - to: staging\n  production: {step: noop}\n  staging: {step: noop}\n",
        ),
        request(
            "yaml-reference-join-all",
            "reference",
            "name: aggregate\nnodes:\n  left: {step: noop, next: merge}\n  right: {step: noop, next: merge}\n  merge: {join: all, run: merge}\n",
        ),
        request(
            "yaml-reference-join-any",
            "reference",
            "name: fallback\nnodes:\n  primary: {step: noop, next: recover}\n  backup: {step: noop, next: recover}\n  recover: {join: any, run: recover}\n",
        ),
        request(
            "yaml-reference-loop",
            "reference",
            "name: polling\nnodes:\n  poll:\n    join: any\n    budget: {max_firings: 5}\n    run: poll\n    select:\n      - when: ${{ !output.ready && generation < 4 }}\n        to: poll\n        back: true\n      - to: done\n  done: {step: noop}\n",
        ),
        request(
            "yaml-reference-select-first",
            "reference",
            "name: choose\nnodes:\n  decide:\n    step: noop\n    select:\n      - when: ${{ input.kind == 'fast' }}\n        to: fast\n      - to: safe\n  fast: {step: noop}\n  safe: {step: noop}\n",
        ),
        request(
            "yaml-reference-select-tiers",
            "reference",
            "name: tiered\nnodes:\n  pick:\n    step: noop\n    tiers:\n      - rule: highest_weight\n        arms:\n          - {to: primary, weight: 10, when: 'params.high'}\n          - {to: secondary, weight: 5, when: 'params.low'}\n      - rule: first\n        arms: [{to: fallback}]\n  primary: {step: noop}\n  secondary: {step: noop}\n  fallback: {step: noop}\n",
        ),
        request(
            "yaml-reference-parallel-branches",
            "reference",
            "name: branches\nnodes:\n  build:\n    run: build\n    parallel: [linux, windows]\n  linux: {run: test-linux}\n  windows: {run: test-windows}\n",
        ),
        request(
            "yaml-reference-for-each",
            "reference",
            "name: matrix\nnodes:\n  test:\n    for_each:\n      items: ${{ input.targets }}\n      max_parallel: 2\n    step: noop\n    config:\n      target: ${{ item }}\n      index: ${{ index }}\n",
        ),
        request(
            "yaml-reference-retry-and-budget",
            "reference",
            "name: resilient\nnodes:\n  request:\n    run: call-service\n    retry: {attempts: 3, initial: 1s, factor: 2, max: 30s}\n    budget: {max_firings: 2, timeout: 60s}\n",
        ),
        request(
            "yaml-reference-source-location-nested",
            "reference",
            "name: located\nnodes:\n  nested:\n    run:\n      command: echo hi\n      env:\n        REGION: us-east\n",
        ),
        request(
            "yaml-syntax-duplicate-key",
            "syntax-negative",
            "name: duplicate\nsteps:\n  - id: one\n    run: first\n    run: second\n",
        ),
        request(
            "yaml-syntax-bad-indentation",
            "syntax-negative",
            "name: indentation\nsteps:\n - id: one\n   run: first\n    input: wrong-indent\n",
        ),
        request(
            "yaml-syntax-unclosed-flow",
            "syntax-negative",
            "name: unclosed\nsteps: [one, two\n",
        ),
        request(
            "yaml-syntax-alias-cycle",
            "syntax-negative",
            "name: aliases\ndefaults: &defaults\n  run: echo\nsteps:\n  - id: loop\n    <<: *defaults\n    nested: &cycle\n      value: *cycle\n",
        ),
        request(
            "yaml-extension-run-on-cancel",
            "extension",
            "name: cleanup\nnodes:\n  release:\n    run: release-resource\n    run_on_cancel: true\n    if: ${{ scope_cancelled }}\n",
        ),
        request(
            "yaml-extension-cancel-group",
            "extension",
            "name: grouped\nnodes:\n  first: {run: first, cancel_group: deploy}\n  second: {run: second, cancel_group: deploy}\n",
        ),
        request(
            "yaml-extension-tolerates-failure",
            "extension",
            "name: tolerant\nnodes:\n  optional:\n    run: optional-check\n    tolerates_failure: true\n",
        ),
        request(
            "yaml-extension-splice-policy",
            "extension",
            "name: dynamic\nnodes:\n  planner: {run: plan, splice: append}\n",
        ),
        request(
            "yaml-extension-weighted-selection",
            "extension",
            "name: weighted\nnodes:\n  pick:\n    step: noop\n    tiers:\n      - rule: weighted_random\n        arms: [{to: a, weight: 1}, {to: b, weight: 3}]\n  a: {step: noop}\n  b: {step: noop}\n",
        ),
        request(
            "yaml-reference-serial-values",
            "reference",
            "name: serial\nnodes:\n  collect:\n    for_each: {items: [red, blue], parallel: false, max_iterations: 2}\n    step: noop\n    config: {label: '${{ item }}', position: '${{ index }}'}\n",
        ),
        request(
            "yaml-extension-workspace-return",
            "extension",
            "name: return\nscopes: [source, review]\nfinish: fix\nnodes:\n  edit: {run: edit, scope: source, next: inspect}\n  inspect: {run: inspect, scope: review, next: fix}\n  fix: {run: fix, scope: source, fresh_workspace: true}\n",
        ),
        request(
            "yaml-extension-ranked-restart",
            "extension",
            "name: decide\nnodes:\n  begin:\n    step: noop\n    tiers:\n      - rule: lowest_rank\n        arms: [{to: begin, rank: 'input.rank', restart: true}, {to: exit, rank: 3}]\n  exit: {step: noop}\n",
        ),
    ]
}

fn main() -> Result<(), Box<dyn Error>> {
    for case in cases() {
        println!("{}", serde_json::to_string(&case)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::cases;
    use serde_json::Value;
    use std::collections::BTreeSet;

    #[test]
    fn requests_are_deterministic_and_without_expected_outputs() {
        let first = cases();
        let second = cases();
        assert_eq!(first, second);
        let ids: BTreeSet<&str> = first
            .iter()
            .filter_map(|case| case.get("id").and_then(Value::as_str))
            .collect();
        assert_eq!(ids.len(), first.len());
        assert!(first.iter().all(|case| case.get("expected").is_none()));
    }

    #[test]
    fn every_request_uses_yaml_input_and_valid_classification() {
        let allowed = ["reference", "syntax-negative", "extension"];
        for case in cases() {
            assert_eq!(case.get("family").and_then(Value::as_str), Some("yaml"));
            assert_eq!(case.get("kind").and_then(Value::as_str), Some("yaml"));
            assert!(
                case.pointer("/input/yaml")
                    .and_then(Value::as_str)
                    .is_some()
            );
            let class = case
                .pointer("/input/classification")
                .and_then(Value::as_str);
            assert!(class.is_some_and(|value| allowed.contains(&value)));
        }
    }

    #[test]
    fn compiler_accepts_supplied_workflows_and_rejects_syntax_errors() {
        for case in cases() {
            let yaml = case["input"]["yaml"].as_str().unwrap_or_default();
            let negative = case["input"]["classification"] == "syntax-negative";
            let checked = scarlett_flow::yaml::load(yaml);
            assert_eq!(checked.is_err(), negative, "{}: {checked:?}", case["id"]);
        }
    }

    #[test]
    fn coverage_includes_reference_constructs_negatives_locations_and_extensions() {
        let all = cases();
        let has = |needle: &str| all.iter().any(|case| case.to_string().contains(needle));
        assert!(has("back: true"));
        assert!(has("select:"));
        assert!(has("parallel:"));
        assert!(has("for_each:"));
        assert!(has("syntax-negative"));
        assert!(has("run_on_cancel"));
        assert!(has("cancel_group"));
        assert!(has("tolerates_failure"));
        assert!(has("splice:"));
    }
}
