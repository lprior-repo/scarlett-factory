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
