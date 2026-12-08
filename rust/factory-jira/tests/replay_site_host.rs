//! Replays `fixtures/site_host.json` (captured from the installed JS
//! `JiraIntegration`): the site `host` (`new URL(baseUrl).host`, which keeps
//! IPv6 brackets and drops the default port) and the base-URL refusals.

use factory_jira::integration::{IntegrationConfig, JiraIntegration};
use factory_jira::transport::{JiraTransport, RawResponse, Request};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/site_host.json");

struct Offline;

impl JiraTransport for Offline {
    fn send(&self, _request: &Request) -> Result<RawResponse, String> {
        Err("no network in replay".to_owned())
    }
}

fn integration(base_url: &str) -> Result<JiraIntegration<Offline>, factory_jira::error::JiraError> {
    JiraIntegration::new(
        IntegrationConfig {
            base_url: base_url.to_owned(),
            email: "a@b.test".to_owned(),
            api_token: Some("tok".to_owned()),
            ..IntegrationConfig::default()
        },
        Offline,
    )
}

#[test]
fn site_host_matches_js_capture() {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE).unwrap_or_default();
    assert!(!cases.is_empty(), "fixture has no cases");
    for case in &cases {
        let base_url = case["baseUrl"].as_str().unwrap_or_default();
        if case["name"] == "diagnostics_site" {
            let built = integration(base_url);
            assert!(built.is_ok(), "{base_url} must construct");
            let Ok(built) = built else { return };
            assert_eq!(
                built.base_url(),
                case["out"]["baseUrl"],
                "baseUrl for {base_url}"
            );
            assert_eq!(
                built.diagnostics()["site"],
                case["out"]["site"],
                "site for {base_url}"
            );
        } else {
            assert_eq!(case["name"], "refuse_base_url", "unexpected case");
            let message = integration(base_url).err().map(|e| e.message().to_owned());
            assert_eq!(
                Value::from(message),
                case["error"],
                "refusal for {base_url}"
            );
        }
    }
}
