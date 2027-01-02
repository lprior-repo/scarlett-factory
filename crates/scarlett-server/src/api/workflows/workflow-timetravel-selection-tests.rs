use super::*;

#[test]
fn ambiguous_fork_target_is_rejected() {
    let workflow = json!({"graph":[{"id":"pair","type":"parallel","steps":[
        {"id":"same","type":"sleep"},{"id":"same","type":"sleep"}
    ]}]});
    let snapshot = json!({"runId":"source","stepExecutionPath":["first","second"],"context":{
        "first":{"status":"success","instancePath":"0/0","output":1},
        "second":{"status":"success","instancePath":"0/1","output":2}
    }});
    let mut body = json!({});
    assert!(prepare(&workflow, &snapshot, &json!({"step":"same"}), false, &mut body).is_err());
    let (plan, _) = prepare(&workflow, &snapshot, &json!({"step":"first"}), false, &mut body).expect("unique target");
    assert_eq!(plan["target"], "0/0");
}

#[test]
fn malformed_child_record_does_not_hide_selected_child() {
    let workflow = json!({"graph":[
        {"id":"invalid","type":"workflow"},
        {"id":"child","type":"workflow","workflowId":"nested"}
    ]});
    let snapshot = json!({"stepExecutionPath":["invalid","child"],"context":{
        "invalid":{"status":"success","childRunId":"old"},
        "child":{"status":"success","instancePath":"1","childRunId":"chosen"}
    }});
    let selected = child_target(&workflow, &snapshot, &json!({"step":["child","work"]}), false)
        .expect("selection").expect("child");
    assert_eq!(selected.2, "nested");
    assert_eq!(selected.3, "chosen");
}

#[test]
fn nested_fork_identity_converges_per_source_attempt() {
    let first = fork_id(&["source", "child", "attempt-1"]);
    assert_eq!(first, fork_id(&["source", "child", "attempt-1"]));
    assert_ne!(first, fork_id(&["source", "child", "attempt-2"]));
    let parent = fork_id(&["source", "step", "attempt-1"]);
    assert_ne!(fork_id(&[parent.as_str(), "0/0", "nested"]), fork_id(&["source", "0/0", "nested"]));
}

#[test]
fn resume_retains_prior_but_not_dependent_success() {
    let workflow = json!({"graph":[
        {"id":"before","type":"sleep"},
        {"id":"ask","type":"suspend"},
        {"id":"after","type":"sleep"}
    ]});
    let snapshot = json!({"runId":"source","stepExecutionPath":["before","ask","after"],"context":{
        "before":{"status":"success","instancePath":"0","output":1},
        "ask":{"status":"suspended","instancePath":"1","suspendPayload":{}},
        "after":{"status":"success","instancePath":"2","output":2}
    }});
    let (plan, retained) = prepare(&workflow, &snapshot, &json!({}), true, &mut json!({})).expect("resume plan");
    assert_eq!(plan["retained"]["0"]["record"]["output"], 1);
    assert!(plan["retained"].get("2").is_none());
    assert!(retained.contains_key("before"));
    assert!(!retained.contains_key("after"));
}

#[test]
fn ambiguous_child_resume_is_rejected_and_index_selects_one() {
    let workflow = json!({"graph":[{"id":"items","type":"foreach","step":
        {"id":"child","type":"workflow","workflowId":"nested"}}]});
    let snapshot = json!({"stepExecutionPath":["child@0/0","child@0/1"],"context":{
        "child@0/0":{"status":"suspended","instancePath":"0/0","childRunId":"one"},
        "child@0/1":{"status":"suspended","instancePath":"0/1","childRunId":"two"}
    }});
    assert!(child_target(&workflow, &snapshot, &json!({}), true).expect("selection").is_err());
    let selected = child_target(&workflow, &snapshot, &json!({"forEachIndex":1}), true)
        .expect("selection").expect("unique child");
    assert_eq!(selected.3, "two");
}

#[test]
fn nested_step_name_selects_its_parent_workflow() {
    let workflow = json!({"graph":[{"id":"child","type":"workflow","workflowId":"nested"}]});
    let snapshot = json!({"stepExecutionPath":["child"],"context":{
        "child":{"status":"suspended","instancePath":"0","childRunId":"child-run",
            "steps":{"ask":{"status":"suspended"}}}
    }});
    let selected = child_target(&workflow, &snapshot, &json!({"step":"ask"}), true)
        .expect("selection").expect("child");
    assert_eq!(selected.3, "child-run");
    assert_eq!(selected.4["step"], "ask");
}
