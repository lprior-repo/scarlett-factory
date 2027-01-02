use super::*;

#[test]
fn channel_status_is_selected_for_the_current_agent() {
    let installations: Vec<Installation> = serde_json::from_value(json!([
        {"agentId":"writer", "status":"active"},
        {"agentId":"reviewer", "status":"disconnected"}
    ])).unwrap();
    assert_eq!(installation_status(&installations, "writer"), Some("active"));
    assert_eq!(installation_status(&installations, "reviewer"), Some("disconnected"));
    assert_eq!(installation_status(&installations, "other"), None);
}
