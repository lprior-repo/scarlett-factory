#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_subagent_pin.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js`: the subagent pinning tail of
//! `createChannelSessionStartHook`). Each case records the ordered
//! `subagents.model.set`, `thread.setSetting` and `thread.getSetting` calls.
//! Capture method: rust/MAP.md ("factory-slack").

use std::cell::RefCell;
use std::collections::HashMap;

use factory_slack::subagent_model::{
    SubagentModels, SubagentSettings, pin_subagent_models, reapply_pinned_subagent_models,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_subagent_pin.jsonl");

/// The session and thread calls the hook makes, in order.
struct Session {
    refuse: Vec<String>,
    pinned: HashMap<String, String>,
    calls: RefCell<Vec<Value>>,
}

impl SubagentModels for Session {
    fn set_model(&self, agent_type: &str, model_id: &str) -> Result<(), String> {
        self.calls
            .borrow_mut()
            .push(json!(["set", agent_type, model_id]));
        if self.refuse.iter().any(|refused| refused == agent_type) {
            return Err("unknown model".to_owned());
        }
        Ok(())
    }
}

impl SubagentSettings for Session {
    fn get_pinned(&self, agent_type: &str) -> Option<String> {
        self.calls
            .borrow_mut()
            .push(json!(["getSetting", agent_type]));
        self.pinned.get(agent_type).cloned()
    }

    fn set_pinned(&self, agent_type: &str, model_id: &str) -> Result<(), String> {
        self.calls
            .borrow_mut()
            .push(json!(["setSetting", agent_type, model_id]));
        Ok(())
    }
}

fn session_for(input: &Value) -> Session {
    let strings = |value: &Value| -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap().to_owned())
            .collect()
    };
    let pinned = input["pinned"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(agent, model)| (agent.clone(), model.as_str().unwrap().to_owned()))
        .collect();
    Session {
        refuse: strings(&input["refuse"]),
        pinned,
        calls: RefCell::new(Vec::new()),
    }
}

/// The hook's selected model in the hydrated branch: the captured fixtures run
/// with no hydrated model, so the hook falls back to `session.model.get()`.
const HYDRATED_MODEL: &str = "m-default";

#[test]
fn subagent_pin_matches_original() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let input = &case["input"];
        let session = session_for(input);

        if input["migrated"].as_bool().unwrap() {
            reapply_pinned_subagent_models(&session, &session);
        } else {
            pin_subagent_models(&session, &session, Some(HYDRATED_MODEL)).unwrap();
        }

        assert_eq!(
            Value::Array(session.calls.borrow().clone()),
            case["expected"]["calls"],
            "{name}"
        );
        cases += 1;
    }
    assert_eq!(cases, 3, "every captured case is replayed");
}
