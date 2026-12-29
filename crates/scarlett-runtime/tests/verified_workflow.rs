use scarlett_runtime::workflow::native::slice::Slice;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    match name {
        "synthetic_success" => serde_json::from_str(include_str!(
            "../../scarlett-core/examples/verified_slice_replay/synthetic_success.json"
        ))
        .unwrap(),
        "synthetic_failed_verification" => serde_json::from_str(include_str!(
            "../../scarlett-core/examples/verified_slice_replay/synthetic_failed_verification.json"
        ))
        .unwrap(),
        "synthetic_spec_rejection" => serde_json::from_str(include_str!(
            "../../scarlett-core/examples/verified_slice_replay/synthetic_spec_rejection.json"
        ))
        .unwrap(),
        "synthetic_review_wait" => serde_json::from_str(include_str!(
            "../../scarlett-core/examples/verified_slice_replay/synthetic_review_wait.json"
        ))
        .unwrap(),
        "synthetic_cancellation" => serde_json::from_str(include_str!(
            "../../scarlett-core/examples/verified_slice_replay/synthetic_cancellation.json"
        ))
        .unwrap(),
        "synthetic_failed_certification" => serde_json::from_str(include_str!(
            "../../scarlett-core/examples/verified_slice_replay/synthetic_failed_certification.json"
        ))
        .unwrap(),
        _ => panic!("unknown synthetic fixture {name}"),
    }
}

fn events(value: &Value) -> &[Value] {
    value["events"].as_array().expect("trace events array")
}

fn prefix(value: &Value, count: usize) -> Value {
    json!({"input_identity": value["input_identity"], "events": events(value)[..count].to_vec()})
}

#[test]
fn all_synthetic_traces_resume_at_every_prefix() {
    for name in [
        "synthetic_success",
        "synthetic_failed_verification",
        "synthetic_spec_rejection",
        "synthetic_review_wait",
        "synthetic_cancellation",
        "synthetic_failed_certification",
    ] {
        let fixture = fixture(name);
        let identity = fixture["input_identity"].as_str().expect("trace identity");
        let mut live = Slice::new(identity).expect("new slice");
        for (index, event) in events(&fixture).iter().enumerate() {
            let current_prefix = prefix(&fixture, index);
            let resumed = Slice::replay(&current_prefix).expect("resume prefix");
            assert_eq!(
                resumed.ready(),
                live.ready(),
                "ready mismatch at {name} prefix {index}"
            );
            assert_eq!(
                resumed.status(),
                live.status(),
                "status mismatch at {name} prefix {index}"
            );
            live.apply(event)
                .unwrap_or_else(|error| panic!("{name} event {index} rejected: {error}"));
        }
        let resumed = Slice::replay(&fixture).expect("resume complete trace");
        assert_eq!(
            resumed.status(),
            live.status(),
            "terminal status mismatch for {name}"
        );
        assert!(
            resumed.ready().is_empty(),
            "terminal trace {name} retained ready stages"
        );
    }
}

#[test]
fn successful_workflow_requires_both_branches_before_join() {
    let fixture = fixture("synthetic_success");
    let branch_start = events(&fixture)
        .iter()
        .position(|event| event["stage"] == "judge")
        .unwrap();
    let branch_prefix = prefix(&fixture, branch_start);
    let before_votes = Slice::replay(&branch_prefix).unwrap();
    assert_eq!(
        before_votes.ready().len(),
        2,
        "both branches must dispatch together"
    );
    assert!(
        before_votes.ready().contains(&"judge"),
        "judge branch must be ready"
    );
    assert!(
        before_votes.ready().contains(&"red_team"),
        "red_team branch must be ready"
    );
    let mut one_vote = before_votes;
    one_vote.apply(&events(&fixture)[branch_start]).unwrap();
    assert_eq!(
        one_vote.ready().len(),
        1,
        "one branch vote cannot prematurely join"
    );
    assert!(
        one_vote.ready().contains(&"red_team"),
        "the unacknowledged branch remains ready"
    );
    one_vote.apply(&events(&fixture)[branch_start + 1]).unwrap();
    assert_eq!(
        one_vote.ready(),
        &["joined"],
        "join must dispatch only after both votes"
    );
}

#[test]
fn branch_order_is_independent() {
    let mut reordered = fixture("synthetic_success");
    let list = reordered["events"].as_array_mut().unwrap();
    let judge = list
        .iter()
        .position(|event| event["stage"] == "judge")
        .unwrap();
    list.swap(judge, judge + 1);
    let slice = Slice::replay(&reordered).expect("reordered branch trace");
    assert_eq!(
        slice.status(),
        "success",
        "reordered branches must still succeed"
    );
}

#[test]
fn terminal_statuses_and_post_terminal_events_are_enforced() {
    let success = fixture("synthetic_success");
    assert_eq!(
        Slice::replay(&success).unwrap().status(),
        "success",
        "successful terminal status"
    );
    let cancel = fixture("synthetic_cancellation");
    assert_eq!(
        Slice::replay(&cancel).unwrap().status(),
        "cancelled",
        "cancel terminal status"
    );

    let mut post_terminal = success.clone();
    post_terminal["events"].as_array_mut().unwrap().push(json!({
        "stage":"start", "outcome":"succeeded", "input_identity":success["input_identity"]
    }));
    assert!(
        Slice::replay(&post_terminal).is_err(),
        "post-terminal event must be rejected"
    );
    assert_eq!(
        Slice::replay(&success).unwrap().status(),
        "success",
        "terminal state remains success"
    );
}

#[test]
fn missing_dispatch_and_skipped_restore_are_rejected() {
    let success = fixture("synthetic_success");
    let mut missing = success.clone();
    let list = missing["events"].as_array_mut().unwrap();
    list.retain(|event| event["stage"] != "restore_spec");
    assert!(
        Slice::replay(&missing).is_err(),
        "skipped restore_spec must be rejected"
    );

    let mut missing_branch = success.clone();
    missing_branch["events"]
        .as_array_mut()
        .unwrap()
        .retain(|event| event["stage"] != "judge");
    assert!(
        Slice::replay(&missing_branch).is_err(),
        "missing branch dispatch must be rejected"
    );
}

#[test]
fn duplicate_vote_and_stale_tree_after_repair_are_rejected() {
    let mut duplicate = fixture("synthetic_success");
    let vote = duplicate["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["stage"] == "judge")
        .unwrap()
        .clone();
    duplicate["events"].as_array_mut().unwrap().insert(13, vote);
    assert!(
        Slice::replay(&duplicate).is_err(),
        "duplicate branch vote must be rejected"
    );

    let mut stale = fixture("synthetic_failed_verification");
    let accepted = stale["events"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .rev()
        .find(|event| event["stage"] == "verify" && event["outcome"] == "accepted")
        .unwrap();
    accepted["tree"] = json!("verified-broken");
    assert!(
        Slice::replay(&stale).is_err(),
        "stale repaired tree must be rejected"
    );
}

#[test]
fn changed_identity_and_attempt_drift_are_rejected() {
    let success = fixture("synthetic_success");
    let mut changed = success.clone();
    changed["events"].as_array_mut().unwrap()[2]["input_identity"] = json!("other-input");
    assert!(
        Slice::replay(&changed).is_err(),
        "changed input identity must be rejected"
    );

    let mut drift = fixture("synthetic_failed_certification");
    let certify = drift["events"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .rev()
        .find(|event| event["stage"] == "certify" && event["outcome"] == "succeeded")
        .unwrap();
    certify["attempt"] = json!(1);
    assert!(
        Slice::replay(&drift).is_err(),
        "certification attempt drift must be rejected"
    );
}

#[test]
fn active_command_identity_is_bound_to_current_readiness() {
    let fixture = fixture("synthetic_success");
    let identity = fixture["input_identity"].as_str().unwrap();
    let mut slice = Slice::new(identity).unwrap();
    let mut event = events(&fixture)[0].clone();
    event["stage"] = json!("preflight");
    assert!(
        slice.apply(&event).is_err(),
        "non-ready active command must be rejected"
    );
    assert_eq!(
        slice.ready(),
        &["start"],
        "failed command must preserve active readiness"
    );
}

#[test]
fn budget_exhaustion_is_reported_without_accepting_an_extra_transition() {
    let fixture = fixture("synthetic_review_wait");
    let source = events(&fixture);
    let identity = fixture["input_identity"].clone();
    let mut sequence = source[..4].to_vec();
    let mut missing_review = source[4].clone();
    missing_review["outcome"] = json!("missing");
    let mut missing_restore = source[5].clone();
    missing_restore["outcome"] = json!("missing");
    let wait_review = json!({
        "stage": "wait_review_spec",
        "outcome": "succeeded",
        "input_identity": identity,
    });
    for _ in 0..40 {
        sequence.push(missing_review.clone());
        sequence.push(missing_restore.clone());
        sequence.push(wait_review.clone());
    }
    sequence.extend(source[4..10].iter().cloned());
    for _ in 0..54 {
        sequence.extend(source[10..17].iter().cloned());
    }
    sequence.extend(source[10..14].iter().cloned());
    let exhausted = json!({"input_identity": fixture["input_identity"], "events": sequence});
    let valid_prefix = prefix(&exhausted, 512);
    let accepted =
        Slice::replay(&valid_prefix).expect("all 512 reachable transitions remain valid");
    assert_eq!(
        accepted.status(),
        "running",
        "budget-boundary prefix remains active"
    );
    let mut over_budget = exhausted;
    over_budget["events"]
        .as_array_mut()
        .unwrap()
        .push(source[14].clone());
    assert!(
        Slice::replay(&over_budget).is_err(),
        "the 513th transition must be rejected by the budget"
    );
}
