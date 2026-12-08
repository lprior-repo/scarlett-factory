//! Replays `gitlabReconciliationInterval` cases captured from the original JS
//! (`dist/integrations/gitlab/reconciliation-config.js`) with a `process.env` fixture per case.

use std::collections::HashMap;

use factory_gitlab::reconciliation_config::gitlab_reconciliation_interval;
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    name: String,
    env: HashMap<String, String>,
    result: Option<u64>,
}

#[test]
fn gitlab_reconciliation_interval_matches_captured_cases() {
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("fixtures/reconciliation_config.json"))
            .unwrap_or_default();
    assert_eq!(cases.len(), 21);
    for case in cases {
        let got = gitlab_reconciliation_interval(|key| case.env.get(key).cloned());
        assert_eq!(got, case.result, "case {}", case.name);
    }
}
