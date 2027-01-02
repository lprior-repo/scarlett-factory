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
    let invalid = json!({"contract":{"version":1,"state":"draft","clauses":[{"number":2,"requirement":"Return a value","kind":{"type":"behavior"}}]},"acceptance_test":"#[test] fn checks() {}","types":"struct Value;","invariants":"Value is valid"});
    let result = tools.write(&json!({"name":"review.contract.json","content":invalid.to_string()}), &cancel).await;
    assert_eq!(result["isError"], true);
    let missing = tools.prepare("submit_plan", &json!({"path":plan["path"],"contractPath":".artifacts/plans/review.contract.json","openDecisions":[]}), None).await;
    assert!(matches!(missing, Some(InteractiveTool::Result(value)) if value["isError"] == true));
    let mut valid = invalid;
    valid["contract"]["clauses"][0]["number"] = json!(1);
    let saved = tools.write(&json!({"name":"review.contract.json","content":valid.to_string()}), &cancel).await;
    assert_eq!(saved["isError"], false);
    let submitted = tools.prepare("submit_plan", &json!({"path":plan["path"],"contractPath":saved["path"],"openDecisions":[]}), None).await;
    assert!(matches!(submitted, Some(InteractiveTool::Suspend(value)) if value["contractDraft"] == valid));
    Ok(())
}
