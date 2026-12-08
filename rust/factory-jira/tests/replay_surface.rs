//! Replays `fixtures/jira_status_stub.json` (captured from
//! `routes/surface.js` `assembleFactoryApiRoutes`) against the ported
//! absent-integration status stub.

use factory_jira::routes::surface::JiraStatusStub;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let doc: Value =
        serde_json::from_str(include_str!("fixtures/jira_status_stub.json")).unwrap_or_default();
    doc["cases"].as_array().cloned().unwrap_or_default()
}

#[test]
fn jira_status_stub_matches_original_for_every_capture() {
    let captured = cases();
    assert_eq!(captured.len(), 5, "fixture must hold all five branches");
    for case in captured {
        let name = case["name"].as_str().unwrap_or_default();
        let stub = JiraStatusStub {
            configured: case["body"]["configured"].as_bool().unwrap_or(false),
            auth_enabled: case["body"]["diagnostics"]["factoryAuthEnabled"]
                .as_bool()
                .unwrap_or(false),
            app_db_configured: case["body"]["diagnostics"]["appDbConfigured"]
                .as_bool()
                .unwrap_or(false),
        };
        let reply = stub.reply();
        assert_eq!(reply.status, 200, "{name}");
        assert_eq!(reply.body, case["body"], "{name}");
    }
}
