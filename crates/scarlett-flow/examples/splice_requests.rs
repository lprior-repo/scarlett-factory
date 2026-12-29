use serde_json::{Value, json};
use std::error::Error;

fn request(id: &str, scenario: Value) -> Value {
    json!({
        "id": id,
        "family": "splice",
        "kind": "splice",
        "input": scenario
    })
}

fn cases() -> Vec<Value> {
    vec![
        request(
            "splice-append-commit",
            json!({
                "graph": {
                    "nodes": ["build", "verify", "publish"],
                    "edges": [["build", "verify"], ["verify", "publish"]],
                    "addition": {"nodes": ["audit"], "edges": [["verify", "audit"]]}
                },
                "scenario": {
                    "policy": "append",
                    "events": ["step:build:success", "splice:add:audit", "admission:audit:admit", "step:audit:success"]
                }
            }),
        ),
        request(
            "splice-append-rollback",
            json!({
                "graph": {
                    "nodes": ["build", "verify"],
                    "edges": [["build", "verify"]],
                    "addition": {"nodes": ["audit"], "edges": [["verify", "audit"]]}
                },
                "scenario": {
                    "policy": "append",
                    "rollback": "restore_pending_addition",
                    "events": ["step:build:success", "splice:add:audit", "step:verify:failure", "rollback:verify", "finish:failed"]
                }
            }),
        ),
        request(
            "splice-replace-own-rollback",
            json!({
                "graph": {
                    "nodes": ["plan", "run", "report"],
                    "edges": [["plan", "run"], ["run", "report"]],
                    "addition": {
                        "attempt_1": {"nodes": ["check-v1"], "edges": [["run", "check-v1"]]},
                        "attempt_2": {"nodes": ["check-v2"], "edges": [["run", "check-v2"]]}
                    }
                },
                "scenario": {
                    "policy": "replace_own",
                    "rollback": "replace_with_empty",
                    "events": ["step:run:success", "splice:add:check-v1", "splice:add:check-v2", "rollback:run", "step:report:success"],
                    "attempt_additions": {"splice:add:check-v1": "addition.attempt_1", "splice:add:check-v2": "addition.attempt_2"}
                }
            }),
        ),
        request(
            "splice-replace-race-before-start",
            json!({
                "graph": {
                    "nodes": ["seed", "gate"],
                    "edges": [["seed", "gate"]],
                    "addition": {"nodes": ["old", "new"], "edges": [["gate", "old"], ["gate", "new"]]}
                },
                "scenario": {
                    "policy": "replace_pending",
                    "race": "replacement_before_old_admitted",
                    "events": ["step:seed:success", "splice:add:old", "splice:replace:new", "admission:new:admit", "step:new:success"]
                }
            }),
        ),
        request(
            "splice-replace-race-after-start",
            json!({
                "graph": {
                    "nodes": ["seed", "gate"],
                    "edges": [["seed", "gate"]],
                    "addition": {"nodes": ["old", "replacement"], "edges": [["gate", "old"], ["gate", "replacement"]]}
                },
                "scenario": {
                    "policy": "replace_pending",
                    "race": "replacement_after_old_started",
                    "events": ["step:seed:success", "splice:add:old", "admission:old:admit", "splice:replace:replacement", "step:old:success", "step:replacement:success"]
                }
            }),
        ),
        request(
            "splice-cancel-rejects-active-addition",
            json!({
                "graph": {
                    "nodes": ["request", "work"],
                    "edges": [["request", "work"]],
                    "addition": {"nodes": ["cleanup"], "edges": [["work", "cleanup"]]}
                },
                "scenario": {
                    "policy": "append",
                    "cancel": "polite",
                    "events": ["step:request:success", "splice:add:cleanup", "cancel:root", "admission:cleanup:admit", "finish:cancelled"]
                }
            }),
        ),
        request(
            "splice-cancel-allows-run-on-cancel",
            json!({
                "graph": {
                    "nodes": ["request"],
                    "edges": [],
                    "addition": {"nodes": ["cleanup"], "run_on_cancel": true}
                },
                "scenario": {
                    "policy": "append",
                    "cancel": "polite",
                    "events": ["cancel:root", "step:request:success", "splice:add:cleanup", "admission:cleanup:admit", "step:cleanup:success"]
                }
            }),
        ),
        request(
            "splice-permission-denied",
            json!({
                "graph": {
                    "nodes": ["limited"],
                    "edges": [],
                    "addition": {"nodes": ["extra"], "edges": [], "requested_policy": "replace_all"}
                },
                "scenario": {
                    "policy": "deny",
                    "events": ["step:limited:success", "splice:add:extra", "splice:rejected:permission", "finish:failed"]
                }
            }),
        ),
        request(
            "splice-permission-inheritance",
            json!({
                "graph": {
                    "nodes": ["parent"],
                    "edges": [],
                    "addition": {"nodes": ["child"], "requested_policy": "append"}
                },
                "scenario": {
                    "policy": "append",
                    "child_policy": "replace_all",
                    "events": ["step:parent:success", "splice:add:child", "splice:child-add:grandchild", "splice:rejected:permission"]
                }
            }),
        ),
        request(
            "splice-invalid-retry",
            json!({
                "graph": {
                    "nodes": ["worker"],
                    "edges": [],
                    "addition": {
                        "attempt_1": {"nodes": ["bad"], "edges": [["missing", "bad"]]},
                        "attempt_2": {"nodes": ["fixed"], "edges": [["worker", "fixed"]]}
                    }
                },
                "scenario": {
                    "policy": "append",
                    "retry": {"max_attempts": 2, "classes": ["invalid_splice"]},
                    "events": ["step:worker:success", "splice:add:bad", "splice:rejected:invalid", "retry:worker:1", "splice:add:fixed", "step:fixed:success"],
                    "attempt_additions": {"splice:add:bad": "addition.attempt_1", "splice:add:fixed": "addition.attempt_2"}
                }
            }),
        ),
        request(
            "splice-retry-cancel-race",
            json!({
                "graph": {
                    "nodes": ["worker"],
                    "edges": [],
                    "addition": {"nodes": ["followup"]}
                },
                "scenario": {
                    "policy": "append",
                    "retry": {"max_attempts": 3, "delay_ms": 1000},
                    "events": ["step:worker:failure", "retry:worker:1:waiting", "cancel:root", "timer:retry:ignored", "finish:cancelled"]
                }
            }),
        ),
        request(
            "splice-overflow-nodes",
            json!({
                "graph": {
                    "nodes": ["source"],
                    "edges": [],
                    "limits": {"max_added_nodes": 2},
                    "addition": {"nodes": ["a", "b", "c"]}
                },
                "scenario": {
                    "policy": "append",
                    "events": ["step:source:success", "splice:add:a,b,c", "splice:rejected:overflow", "finish:failed"]
                }
            }),
        ),
        request(
            "splice-overflow-payload",
            json!({
                "graph": {
                    "nodes": ["source"],
                    "edges": [],
                    "limits": {"max_payload_bytes": 8},
                    "addition": {"nodes": ["large"], "payload": "0123456789"}
                },
                "scenario": {
                    "policy": "append",
                    "events": ["step:source:success", "splice:add:large", "splice:rejected:overflow_payload", "finish:failed"]
                }
            }),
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
    fn requests_have_unique_ids_and_no_expected_field() {
        let cases = cases();
        let ids: BTreeSet<&str> = cases
            .iter()
            .filter_map(|case| case.get("id").and_then(Value::as_str))
            .collect();
        assert_eq!(ids.len(), cases.len());
        assert!(cases.iter().all(|case| case.get("expected").is_none()));
    }

    #[test]
    fn representative_distinctions_are_encoded() {
        let cases = cases();
        let has = |needle: &str| cases.iter().any(|case| case.to_string().contains(needle));
        assert!(has("rollback"));
        assert!(has("replacement_after_old_started"));
        assert!(has("cancel"));
        assert!(has("permission"));
        assert!(has("retry"));
        assert!(has("overflow"));
        assert!(cases.iter().all(|case| case["input"]["graph"].is_object()));
        assert!(
            cases
                .iter()
                .all(|case| case["input"]["scenario"]["events"].is_array())
        );
    }
}
