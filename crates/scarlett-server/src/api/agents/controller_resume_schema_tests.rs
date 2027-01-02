use super::*;
use scarlett_runtime::turn::{approval_park::ParkingApprovalGate, controller_turn::AsyncApprovalGate};

#[test]
fn invalid_schema_answer_leaves_suspension_available() -> Result<(), Box<dyn std::error::Error>> {
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(hub.clone(), "thread", "run");
    let schema = json!({"type":"object","properties":{"choice":{"type":"string"}},"required":["choice"]});
    gate.arm_interactive_schema("call", "custom", Some(&schema))?;
    let invalid = Parsed { tool_call_id: "call".into(), approved: false, always_allow: false, run_id: Some("run".into()), resume_data: json!({"choice":5}) };
    let (status, body, _) = suspension_response(&hub, &invalid, "thread");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["reason"], "invalid_resume_data");
    let valid = Parsed { resume_data: json!({"choice":"yes"}), ..invalid };
    assert_eq!(suspension_response(&hub, &valid, "thread").1["ok"], true);
    Ok(())
}
