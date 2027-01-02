use super::*;
use scarlett_runtime::turn::controller_turn::InteractiveTool;
use serde_json::json;
use std::sync::{Arc, atomic::AtomicBool};

#[tokio::test]
async fn contract_submission_rejects_out_of_order_clauses() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let tools = InteractiveTools::new(Some(PlanWorkspace::Root(root.path().to_owned())), None, false);
    let cancel = Arc::new(AtomicBool::new(false));
    let plan = tools.write(&json!({"name":"review","content":"Review this plan"}), &cancel).await;
    assert_eq!(plan["isError"], false);
    let invalid = json!({"contract":{"version":1,"state":"draft","clauses":[{"number":2,"requirement":"Return a value","kind":{"type":"behavior"}}]},"acceptance_test":"#[test] fn spec_001_example_checks() {} #[test] fn spec_001_property_checks() {}","types":"struct Value;","invariants":"Value is valid"});
    let result = tools.write(&json!({"name":"review.contract.json","content":invalid.to_string()}), &cancel).await;
    assert_eq!(result["isError"], true);
    let missing = tools.prepare("submit_plan", &json!({"path":plan["path"],"contractPath":".artifacts/plans/review.contract.json","openDecisions":[]}), None).await;
    assert!(matches!(missing, Some(InteractiveTool::Result(value)) if value["isError"] == true));
    let mut valid = invalid;
    valid["contract"]["clauses"][0]["number"] = json!(1);
    for (source, missing) in [
        ("#[test] fn spec_001_example_checks() {}", "clause 001 requires both"),
        ("#[test] fn spec_002_example_checks() {}", "undeclared clause 002"),
        ("#[test] fn unnamed() {}", "unlinked contract test unnamed"),
    ] {
        let mut incomplete = valid.clone();
        incomplete["acceptance_test"] = json!(source);
        let refusal = tools.write(&json!({"name":"review.contract.json","content":incomplete.to_string()}), &cancel).await;
        assert_eq!(refusal["isError"], true);
        assert!(refusal["content"].as_str().is_some_and(|error| error.contains(missing)));
    }
    let saved = tools.write(&json!({"name":"review.contract.json","content":valid.to_string()}), &cancel).await;
    assert_eq!(saved["isError"], false);
    let submitted = tools.prepare("submit_plan", &json!({"path":plan["path"],"contractPath":saved["path"],"openDecisions":[]}), None).await;
    assert!(matches!(submitted, Some(InteractiveTool::Suspend(value)) if value["contractDraft"] == valid));
    Ok(())
}
