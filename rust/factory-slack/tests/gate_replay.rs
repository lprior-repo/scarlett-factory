#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_gate.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js` `gateDispatch`, with a recording
//! `requestContext`). Capture method: rust/MAP.md ("factory-slack").
//! Compared: whether the sender stamp is set (`senderStamp` in the JS
//! `requestContextSets`) and the home flag (`gate.home`).
use std::cell::RefCell;

use factory_slack::connect::{ProjectDirectory, SetDefaultFactory, StoreError};
use factory_slack::slack_dispatch::{
    AccountKey, AccountLinks, Gate, InboundMessage, LinkButton, OwnerStatus, PromptCard,
    ReplyThread, RunFactoryKind, SenderLink, gate_dispatch,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_gate.jsonl");

struct Thread {
    is_dm: bool,
    posts: RefCell<Vec<Value>>,
}

fn card_json(card: &PromptCard) -> Value {
    let LinkButton { url, label } = &card.button;
    json!({
        "title": card.title,
        "texts": [card.text],
        "button": { "url": url, "label": label },
    })
}

impl ReplyThread for Thread {
    fn platform(&self) -> &str {
        "slack"
    }

    fn is_dm(&self) -> bool {
        self.is_dm
    }

    fn mention(&self, user_id: &str) -> String {
        format!("<@{user_id}>")
    }

    fn post_card(&self, card: &PromptCard) -> Result<(), StoreError> {
        self.posts
            .borrow_mut()
            .push(json!({ "kind": "post", "card": card_json(card) }));
        Ok(())
    }

    /// The caller always posts ephemerals with `fallbackToDM: true`.
    fn post_ephemeral_card(
        &self,
        author_user_id: &str,
        card: &PromptCard,
    ) -> Result<(), StoreError> {
        self.posts.borrow_mut().push(json!({
            "kind": "ephemeral",
            "author": author_user_id,
            "card": card_json(card),
            "fallbackToDM": true,
        }));
        Ok(())
    }

    fn post_text(&self, text: &str) -> Result<(), StoreError> {
        self.posts
            .borrow_mut()
            .push(json!({ "kind": "text", "text": text }));
        Ok(())
    }
}

struct Accounts {
    link: Option<SenderLink>,
    defaults: RefCell<Vec<Value>>,
}

impl AccountLinks for Accounts {
    fn get_account_link(&self, _key: &AccountKey) -> Result<Option<SenderLink>, StoreError> {
        Ok(self.link.clone())
    }

    fn set_default_factory(&self, update: &SetDefaultFactory) -> Result<bool, StoreError> {
        self.defaults.borrow_mut().push(json!({
            "platform": update.platform,
            "externalTeamId": update.external_team_id,
            "externalUserId": update.external_user_id,
            "userId": update.user_id,
            "factoryProjectId": update.factory_project_id,
        }));
        Ok(true)
    }
}

struct Projects {
    list: Vec<String>,
    existing: Vec<String>,
    list_calls: RefCell<Vec<String>>,
}

impl ProjectDirectory for Projects {
    fn get(&self, _org_id: &str, id: &Value) -> Result<bool, StoreError> {
        Ok(id
            .as_str()
            .is_some_and(|id| self.existing.iter().any(|e| e == id)))
    }

    fn list_ids(&self, org_id: &str) -> Result<Vec<String>, StoreError> {
        self.list_calls.borrow_mut().push(org_id.to_owned());
        Ok(self.list.clone())
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn link_from(value: &Value) -> Option<SenderLink> {
    let user_id = str_field(value, "userId")?.to_owned();
    Some(SenderLink {
        user_id,
        org_id: str_field(value, "orgId").map(str::to_owned),
        default_factory_project_id: str_field(value, "defaultFactoryProjectId").map(str::to_owned),
    })
}

fn gate_stamp_case(name: &str, input: &Value) -> Option<(bool, bool)> {
    let is_dm = input.get("isDM").and_then(Value::as_bool).unwrap_or(false);
    let link = link_from(&input["link"]).unwrap();
    let thread = Thread {
        is_dm,
        posts: RefCell::new(Vec::new()),
    };
    let accounts = Accounts {
        link: Some(link),
        defaults: RefCell::new(Vec::new()),
    };
    let projects = input
        .get("projects")
        .filter(|p| !p.is_null())
        .map(|p| Projects {
            list: p["list"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect(),
            existing: p["existing"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect(),
            list_calls: RefCell::new(Vec::new()),
        });
    let message = InboundMessage {
        author_user_id: input["link"]["userId"].as_str().unwrap().to_owned(),
        raw: json!({ "team_id": "T1" }),
    };
    let gate = gate_dispatch(
        &thread,
        &message,
        Some(&accounts),
        projects.as_ref(),
        true,
        None,
        |_| Ok(OwnerStatus::Ready(RunFactoryKind::None)),
    )
    .unwrap();
    match gate {
        Gate::Stop => None,
        Gate::Linked(run) => Some((run.stamps_sender, run.home_factory.is_some())),
        other => panic!("{name}: unexpected gate {other:?}"),
    }
}

#[test]
fn gate_fixtures_replay_against_original_js() {
    let mut checked = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let expected = &case["expected"]["gate"];
        let stamped = case["expected"]["requestContextSets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|set| set["key"] == "senderStamp");
        let got = gate_stamp_case(name, &case["input"]);
        if expected.as_str() == Some("stop") {
            assert!(got.is_none(), "expected stop: {name}");
        } else {
            let (stamps, home) = got.unwrap_or_else(|| panic!("expected linked: {name}"));
            assert_eq!(stamps, stamped, "stamp mismatch: {name}");
            assert_eq!(
                home,
                expected["home"].as_bool().unwrap(),
                "home mismatch: {name}"
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 9, "fixture file lost cases");
}
