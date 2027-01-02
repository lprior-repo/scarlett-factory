use super::{
    contract_update, needs_owner, parse_pending, parse_submission, pending_records, settle,
};
use serde_json::{Value, json};

fn submission() -> Value {
    json!({
        "id": "large-input",
        "kind": "ambiguity",
        "question": "How should large inputs be handled?",
        "default": "Reject inputs above the limit",
        "consequences": {
            "observableBehavior": false,
            "publicApi": false,
            "budget": false,
            "costlyToReverse": false
        }
    })
}

#[test]
fn reordered_question_cannot_be_submitted_twice() {
    let first = submission();
    let mut second = submission();
    second["id"] = json!("same-question");
    second["question"] = json!("Should large inputs be handled how?");
    assert!(parse_submission(&json!([first, second])).is_err());
    let mut distinct = submission();
    distinct["id"] = json!("different-question");
    distinct["question"] = json!("How should large inputs be handled now?");
    assert!(parse_submission(&json!([submission(), distinct])).is_ok());
}

#[test]
fn any_consequence_requires_owner_approval_after_reloading_the_plan() {
    for field in [
        "observableBehavior",
        "publicApi",
        "budget",
        "costlyToReverse",
    ] {
        let mut input = submission();
        input["consequences"][field] = json!(true);
        let decisions = parse_submission(&json!([input])).unwrap();
        let pending = pending_records(&decisions, Some(("card", &Value::Null))).unwrap();
        let bytes = serde_json::to_vec(&pending).unwrap();
        let restored: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(needs_owner(&parse_pending(&restored).unwrap()), "{field}");
        assert_eq!(restored[0]["status"], "needs_owner");
    }
    let harmless = parse_submission(&json!([submission()])).unwrap();
    assert!(!needs_owner(&harmless));
    let mut labeled = submission();
    labeled["impact"] = json!("harmless");
    assert!(parse_submission(&json!([labeled])).is_err());
    let mut incomplete = submission();
    incomplete["consequences"]
        .as_object_mut()
        .unwrap()
        .remove("budget");
    assert!(parse_submission(&json!([incomplete])).is_err());
}

#[test]
fn unverified_kind_survives_submission_and_record_reload() {
    let mut input = submission();
    input["kind"] = json!("unverified");
    let decisions = parse_submission(&json!([input])).unwrap();
    let settled = settle(decisions, None).unwrap();
    let contract = contract_update("card", &Value::Null, &settled).unwrap();
    let bytes = serde_json::to_vec(&contract["openDecisions"]).unwrap();
    let restored: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(restored[0]["kind"], "unverified");
    assert!(parse_pending(&restored).is_err());
    assert_eq!(restored[0]["status"], "defaulted");
}

#[test]
fn conflict_kind_survives_submission_and_record_reload() {
    let mut input = submission();
    input["kind"] = json!("conflict");
    let decisions = parse_submission(&json!([input])).unwrap();
    let settled = settle(decisions, None).unwrap();
    let contract = contract_update("card", &Value::Null, &settled).unwrap();
    let bytes = serde_json::to_vec(&contract["openDecisions"]).unwrap();
    let restored: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(restored[0]["kind"], "conflict");
    assert!(parse_pending(&restored).is_err());
    assert_eq!(restored[0]["status"], "defaulted");
}

#[test]
fn answered_records_cannot_be_reloaded_as_pending() {
    let decisions = parse_submission(&json!([submission()])).unwrap();
    let settled = settle(decisions, Some(&json!({"large-input":"Stream the input"}))).unwrap();
    let contract = contract_update("card", &Value::Null, &settled).unwrap();
    assert_eq!(contract["openDecisions"][0]["status"], "answered");
    assert_eq!(contract["openDecisions"][0]["answer"], "Stream the input");
    assert!(parse_pending(&contract["openDecisions"]).is_err());
}

#[test]
fn pending_reload_requires_an_explicit_pending_status() {
    let decisions = parse_submission(&json!([submission()])).unwrap();
    let mut records = json!(pending_records(&decisions, None).unwrap());
    assert!(parse_pending(&records).is_ok());
    records[0].as_object_mut().unwrap().remove("status");
    assert!(parse_pending(&records).is_err());
}

#[test]
fn unresolved_decisions_do_not_create_contract_requirements() {
    let earlier = json!([
        {"id":"pending", "question":"Which size?", "default":"Ten", "status":"needs_owner"},
        {"id":"defaulted", "question":"Which format?", "answer":"JSON", "status":"defaulted"},
        {"id":"answered", "question":"Which limit?", "answer":"Twenty", "status":"answered"}
    ]);
    let update = contract_update("card", &earlier, &[]).unwrap();
    assert_eq!(update["openDecisions"].as_array().unwrap().len(), 3);
    assert_eq!(update["decisionClauses"], json!([
        {"id":"decision-defaulted", "question":"Which format?", "requirement":"JSON"},
        {"id":"decision-answered", "question":"Which limit?", "requirement":"Twenty"}
    ]));
}

#[test]
fn duplicate_recorded_decisions_cannot_create_duplicate_clauses() {
    let entry = json!({"id":"first", "question":"Which limit?", "answer":"Ten", "status":"answered"});
    let other_id = json!({"id":"first", "question":"Another question?", "answer":"Twenty", "status":"answered"});
    let other_question = json!({"id":"second", "question":"which limit", "answer":"Twenty", "status":"answered"});
    assert!(contract_update("card", &json!([entry.clone()]), &[]).is_ok());
    assert!(contract_update("card", &json!([entry.clone(), other_id]), &[]).is_err());
    assert!(contract_update("card", &json!([entry, other_question]), &[]).is_err());
}

#[test]
fn a_recorded_answer_keeps_its_clause_and_blocks_the_same_question() {
    let mut input = submission();
    input["consequences"]["observableBehavior"] = json!(true);
    let decisions = parse_submission(&json!([&input])).unwrap();
    let pending = pending_records(&decisions, Some(("card", &Value::Null))).unwrap();
    let restored = parse_pending(&json!(pending)).unwrap();
    let answers = json!({"large-input": "Stream inputs above the limit"});
    let settled = settle(restored, Some(&answers)).unwrap();
    let contract = contract_update("card", &Value::Null, &settled).unwrap();
    assert_eq!(pending[0]["workItemId"], "card");
    assert_eq!(pending[0]["clauseId"], contract["decisionClauses"][0]["id"]);
    assert_eq!(
        contract["decisionClauses"][0]["requirement"],
        "Stream inputs above the limit"
    );

    let mut repeated = input.clone();
    repeated["id"] = json!("another-id");
    repeated["question"] = json!("  how should large inputs\nbe handled  ");
    let repeated = parse_submission(&json!([repeated])).unwrap();
    let earlier = &contract["openDecisions"];
    assert!(pending_records(&repeated, Some(("card", earlier))).is_err());
    assert!(contract_update("card", earlier, &settled).is_err());

    let mut unrelated = input;
    unrelated["id"] = json!("empty-input");
    unrelated["question"] = json!("How should empty inputs be handled?");
    let unrelated = parse_submission(&json!([unrelated])).unwrap();
    assert!(pending_records(&unrelated, Some(("card", earlier))).is_ok());
}
