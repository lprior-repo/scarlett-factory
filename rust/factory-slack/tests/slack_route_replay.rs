#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_route.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js`: `resolveLinkedSender`, `resolveFactoryForLink`).
//! Capture method: rust/MAP.md ("factory-slack").

use std::cell::RefCell;

use factory_slack::connect::{ProjectDirectory, SetDefaultFactory, StoreError};
use factory_slack::slack_dispatch::{
    AccountKey, AccountLinks, FactoryRoute, Gate, InboundMessage, LinkButton, PromptCard,
    ReplyThread, SenderLink, gate_dispatch, resolve_factory_for_link, resolve_linked_sender,
    web_public_url,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_route.jsonl");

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

fn link_json(link: &SenderLink) -> Value {
    json!({
        "userId": link.user_id,
        "orgId": link.org_id,
        "defaultFactoryProjectId": link.default_factory_project_id,
    })
}

fn key() -> AccountKey {
    AccountKey {
        platform: "slack".to_owned(),
        external_team_id: "T1".to_owned(),
        external_user_id: "U1".to_owned(),
    }
}

fn linked_sender_result(
    thread: &Thread,
    message: &InboundMessage,
    accounts: &Accounts,
    addressed: bool,
    public_url: Option<&str>,
) -> Value {
    match resolve_linked_sender(thread, message, accounts, addressed, public_url) {
        Ok(gate) => match gate {
            factory_slack::slack_dispatch::SenderGate::Linked { link, key } => json!({
                "status": "linked",
                "link": link_json(&link),
                "key": {
                    "platform": key.platform,
                    "externalTeamId": key.external_team_id,
                    "externalUserId": key.external_user_id,
                },
            }),
            factory_slack::slack_dispatch::SenderGate::Blocked => {
                json!({ "status": "blocked" })
            }
        },
        Err(err) => panic!("store error {err:?}"),
    }
}

fn ungated_sender_result(
    thread: &Thread,
    message: &InboundMessage,
    addressed: bool,
    public_url: Option<&str>,
) -> Value {
    let no_projects: Option<&Projects> = None;
    match gate_dispatch(
        thread,
        message,
        None::<&Accounts>,
        no_projects,
        addressed,
        public_url,
        |_| panic!("owner must not be consulted without links"),
    ) {
        Ok(Gate::Unlinked) => json!({ "status": "ungated" }),
        other => panic!("expected ungated, got {other:?}"),
    }
}

fn sender_case(input: &Value) -> Value {
    let is_dm = input.get("isDM").and_then(Value::as_bool).unwrap_or(false);
    let addressed = input
        .get("addressed")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let public_url = web_public_url(str_field(input, "publicUrl"), None);
    let user_id = str_field(input, "userId").unwrap_or_default().to_owned();
    let raw = match str_field(input, "teamId") {
        Some(team) => json!({ "team_id": team }),
        None => json!({}),
    };
    let message = InboundMessage {
        author_user_id: user_id,
        raw,
    };
    let thread = Thread {
        is_dm,
        posts: RefCell::new(Vec::new()),
    };
    let accounts = Accounts {
        link: link_from(input.get("link").unwrap_or(&Value::Null)),
        defaults: RefCell::new(Vec::new()),
    };
    let has_links = input
        .get("accountLinks")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let result = if has_links {
        linked_sender_result(&thread, &message, &accounts, addressed, public_url)
    } else {
        ungated_sender_result(&thread, &message, addressed, public_url)
    };
    json!({ "result": result, "posts": thread.posts.into_inner() })
}

fn route_case(input: &Value) -> Value {
    let is_dm = input.get("isDM").and_then(Value::as_bool).unwrap_or(false);
    let public_url = web_public_url(str_field(input, "publicUrl"), None);
    let thread = Thread {
        is_dm,
        posts: RefCell::new(Vec::new()),
    };
    let accounts = Accounts {
        link: None,
        defaults: RefCell::new(Vec::new()),
    };
    let link = link_from(input.get("link").unwrap_or(&Value::Null)).unwrap();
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
    let route = resolve_factory_for_link(
        &thread,
        &link,
        &key(),
        &accounts,
        projects.as_ref(),
        public_url,
    )
    .unwrap();
    let result = match route {
        FactoryRoute::Ungated => json!({ "status": "ungated" }),
        FactoryRoute::Resolved { factory_project_id } => {
            json!({ "status": "resolved", "factoryProjectId": factory_project_id })
        }
        FactoryRoute::Blocked => json!({ "status": "blocked" }),
    };
    json!({
        "result": result,
        "posts": thread.posts.into_inner(),
        "defaults": accounts.defaults.into_inner(),
        "listCalls": projects
            .map(|p| p.list_calls.into_inner())
            .unwrap_or_default(),
    })
}

#[test]
fn route_fixtures_replay_against_original_js() {
    let mut count = 0;
    for line in FIXTURES.lines().filter(|l| !l.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let input = &case["input"];
        let actual = match case["fn"].as_str().unwrap() {
            "resolve_linked_sender" => sender_case(input),
            "resolve_factory_for_link" => route_case(input),
            other => panic!("unknown fixture fn {other}"),
        };
        assert_eq!(actual, case["expected"], "fixture {}", case["name"]);
        count += 1;
    }
    assert_eq!(count, 20);
}
