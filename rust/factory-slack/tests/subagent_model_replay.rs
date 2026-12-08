#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_subagent_model.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js`: `applySubagentModel`).
//! Capture method: rust/MAP.md ("factory-slack").

use std::cell::RefCell;

use factory_slack::subagent_model::{SubagentModels, apply_subagent_model};
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/slack_subagent_model.jsonl");

/// Records each `set` call; refuses with the fixture's message when asked to.
struct Setter {
    refuse: Option<String>,
    sets: RefCell<Vec<(String, String)>>,
}

impl SubagentModels for Setter {
    fn set_model(&self, agent_type: &str, model_id: &str) -> Result<(), String> {
        self.sets
            .borrow_mut()
            .push((model_id.to_owned(), agent_type.to_owned()));
        match &self.refuse {
            Some(message) => Err(message.clone()),
            None => Ok(()),
        }
    }
}

#[test]
fn subagent_model_matches_original() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let input = &case["input"];
        let expected = &case["expected"];

        let setter = Setter {
            refuse: input["message"].as_str().map(str::to_owned),
            sets: RefCell::new(Vec::new()),
        };
        let applied = apply_subagent_model(
            &setter,
            input["agentType"].as_str().unwrap(),
            input["modelId"].as_str().unwrap(),
        );

        assert_eq!(Some(applied), expected["result"].as_bool(), "{name}");
        let want: Vec<(String, String)> = expected["sets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|set| {
                (
                    set["modelId"].as_str().unwrap().to_owned(),
                    set["agentType"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        assert_eq!(*setter.sets.borrow(), want, "{name}: sets");
        cases += 1;
    }
    assert_eq!(cases, 2, "fixture row count changed");
}
