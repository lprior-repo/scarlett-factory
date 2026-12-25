use scarlett_runtime::turn::approval_park::ApprovalHub;
use serde_json::json;

#[test]
fn closed_hub_does_not_resume_a_claimed_suspension() {
    let hub = ApprovalHub::default();
    hub.with_state(|state| state.register_suspension("call-1", "thread-1", "run-1"))
        .expect("suspension registers");
    let claim = hub
        .with_state(|state| state.claim_suspension(Some("call-1"), Some("thread-1"), Some("run-1")))
        .expect("suspension is claimed");
    assert_eq!(claim["accepted"], true);

    hub.close().expect("hub closes");
    let resume = hub
        .respond_to_suspension(
            json!("answer"),
            Some("call-1"),
            Some("thread-1"),
            Some("run-1"),
        )
        .expect("response call succeeds");
    assert!(resume.is_none(), "closed hub must not produce a resume");
}
