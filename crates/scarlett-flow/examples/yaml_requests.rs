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
            "name: build\nsteps:\n  - id: compile\n    run: cargo build\n",
        ),
        request(
            "yaml-reference-step-input-output",
            "reference",
            "name: transform\nsteps:\n  - id: fetch\n    run: fetch-data\n    input:\n      source: catalog\n    output: result.json\n",
        ),
        request(
            "yaml-reference-conditional-and-routing",
            "reference",
            "name: deploy\nsteps:\n  - id: check\n    if: ${{ inputs.ready }}\n    run: check\n  - id: publish\n    routing:\n      - if: ${{ steps.check.success }}\n        to: production\n      - to: staging\n",
        ),
        request(
            "yaml-reference-join-all",
            "reference",
            "name: aggregate\nsteps:\n  - id: merge\n    join: all\n    needs: [left, right]\n    run: merge\n",
        ),
        request(
            "yaml-reference-join-any",
            "reference",
            "name: fallback\nsteps:\n  - id: recover\n    join: any\n    needs: [primary, backup]\n    run: recover\n",
        ),
        request(
            "yaml-reference-loop",
            "reference",
            "name: polling\nsteps:\n  - id: poll\n    run: poll\n    loop:\n      until: ${{ steps.poll.output.ready }}\n      max: 5\n      backoff: 1s\n",
        ),
        request(
            "yaml-reference-select-first",
            "reference",
            "name: choose\nselect:\n  policy: first\n  arms:\n    - when: ${{ inputs.kind == 'fast' }}\n      to: fast\n    - when: true\n      to: safe\n",
        ),
        request(
            "yaml-reference-select-tiers",
            "reference",
            "name: tiered\nselect:\n  policy: tiers\n  tiers:\n    - rule: highest_weight\n      arms:\n        - to: primary\n          weight: 10\n        - to: secondary\n          weight: 5\n    - rule: first\n      arms:\n        - to: fallback\n",
        ),
        request(
            "yaml-reference-parallel-branches",
            "reference",
            "name: fanout\nparallel:\n  - steps:\n      - id: linux\n        run: test-linux\n  - steps:\n      - id: windows\n        run: test-windows\n",
        ),
        request(
            "yaml-reference-for-each",
            "reference",
            "name: matrix\nsteps:\n  - id: test\n    for_each: ${{ inputs.targets }}\n    run: test\n    with:\n      target: ${{ item }}\n      index: ${{ index }}\n",
        ),
        request(
            "yaml-reference-retry-and-budget",
            "reference",
            "name: resilient\nsteps:\n  - id: request\n    run: call-service\n    retry:\n      attempts: 3\n      delay: 1s\n      factor: 2\n      max: 30s\n    budget:\n      firings: 2\n      timeout: 60s\n",
        ),
        request(
            "yaml-reference-source-location-nested",
            "reference",
            "name: located\nsteps:\n  - id: nested\n    run:\n      command: echo hi\n      env:\n        REGION: us-east\n",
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
            "name: cleanup\nsteps:\n  - id: release\n    run: release-resource\n    run_on_cancel: true\n",
        ),
        request(
            "yaml-extension-cancel-group",
            "extension",
            "name: grouped\nsteps:\n  - id: first\n    run: first\n    cancel_group: deploy\n  - id: second\n    run: second\n    cancel_group: deploy\n",
        ),
        request(
            "yaml-extension-tolerates-failure",
            "extension",
            "name: tolerant\nsteps:\n  - id: optional\n    run: optional-check\n    tolerates_failure: true\n",
        ),
        request(
            "yaml-extension-splice-policy",
            "extension",
            "name: dynamic\nsteps:\n  - id: planner\n    run: plan\n    splice: append\n",
        ),
        request(
            "yaml-extension-weighted-selection",
            "extension",
            "name: weighted\nselect:\n  policy: weighted_random\n  arms:\n    - to: a\n      weight: 1\n    - to: b\n      weight: 3\n",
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
    fn coverage_includes_reference_constructs_negatives_locations_and_extensions() {
        let all = cases();
        let has = |needle: &str| all.iter().any(|case| case.to_string().contains(needle));
        assert!(has("loop:"));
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
