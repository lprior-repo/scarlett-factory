#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_channel.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js`: `createChannelResourceIdResolver`) with the
//! source-control reads mocked. Capture method: rust/MAP.md ("factory-slack").

use std::cell::RefCell;
use std::rc::Rc;

use factory_slack::connect::{ProjectDirectory, SetDefaultFactory, StoreError};
use factory_slack::slack_channel::{
    ChannelError, ChannelThread, MissingRepository, NewSession, PrimaryRepository, SourceControl,
    Visibility, resolve_channel_resource_id,
};
use factory_slack::slack_dispatch::{AccountKey, AccountLinks, InboundMessage, SenderLink};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_channel.jsonl");

#[derive(Default)]
struct Log {
    get_for_branch: Vec<Value>,
    create: Vec<Value>,
    existing_session: Option<String>,
    create_throws: bool,
}

type SharedLog = Rc<RefCell<Log>>;

/// One provider's canned answers from the fixture's `providers` entry.
struct MockSource {
    provider: Value,
    log: SharedLog,
}

fn store_failure() -> StoreError {
    StoreError("boom".to_owned())
}

fn probe(value: &Value) -> Result<bool, StoreError> {
    match value {
        Value::Bool(answer) => Ok(*answer),
        _ => Err(store_failure()),
    }
}

fn primary_of(value: &Value) -> Result<PrimaryRepository, StoreError> {
    if value.as_str() == Some("throw") {
        return Err(store_failure());
    }
    if value["found"] == true {
        return Ok(PrimaryRepository::Found {
            project_repository_id: value["projectRepositoryId"].as_str().unwrap().to_owned(),
            base_branch: value["baseBranch"].as_str().unwrap().to_owned(),
        });
    }
    match value["reason"].as_str() {
        Some("connection") => Ok(PrimaryRepository::Missing(MissingRepository::Connection)),
        Some("repository") => Ok(PrimaryRepository::Missing(MissingRepository::Repository)),
        other => panic!("unknown reason {other:?}"),
    }
}

impl SourceControl for MockSource {
    fn has_connections(&self, _org_id: &str, _factory: &str) -> Result<bool, StoreError> {
        probe(&self.provider["hasConnections"])
    }

    fn has_linked_repository(&self, _org_id: &str, _factory: &str) -> Result<bool, StoreError> {
        probe(&self.provider["linked"])
    }

    fn primary_repository(
        &self,
        _org_id: &str,
        _factory: &str,
    ) -> Result<PrimaryRepository, StoreError> {
        primary_of(&self.provider["primary"])
    }

    fn session_for_branch(
        &self,
        factory: &str,
        user_id: &str,
        branch: &str,
    ) -> Result<Option<String>, StoreError> {
        let mut log = self.log.borrow_mut();
        log.get_for_branch
            .push(json!({ "factoryProjectId": factory, "userId": user_id, "branch": branch }));
        Ok(log.existing_session.clone())
    }

    fn create_session(&self, session: &NewSession) -> Result<String, StoreError> {
        let mut log = self.log.borrow_mut();
        if log.create_throws {
            return Err(store_failure());
        }
        let visibility = match session.visibility {
            Visibility::Org => "org",
            Visibility::Private => "private",
        };
        log.create.push(json!({
            "sessionId": session.session_id,
            "projectRepositoryId": session.project_repository_id,
            "factoryProjectId": session.factory_project_id,
            "orgId": session.org_id,
            "userId": session.user_id,
            "branch": session.branch,
            "baseBranch": session.base_branch,
            "visibility": visibility,
        }));
        Ok("sess_new".to_owned())
    }
}

struct MockAccounts {
    link: Option<SenderLink>,
    throws: bool,
    set_default_calls: RefCell<usize>,
}

impl AccountLinks for MockAccounts {
    fn get_account_link(&self, _key: &AccountKey) -> Result<Option<SenderLink>, StoreError> {
        if self.throws {
            return Err(store_failure());
        }
        Ok(self.link.clone())
    }

    fn set_default_factory(&self, _update: &SetDefaultFactory) -> Result<bool, StoreError> {
        *self.set_default_calls.borrow_mut() += 1;
        Ok(true)
    }
}

struct MockProjects {
    existing: Vec<String>,
    list: Vec<String>,
}

impl ProjectDirectory for MockProjects {
    fn get(&self, _org_id: &str, id: &Value) -> Result<bool, StoreError> {
        Ok(id
            .as_str()
            .is_some_and(|id| self.existing.iter().any(|known| known == id)))
    }

    fn list_ids(&self, _org_id: &str) -> Result<Vec<String>, StoreError> {
        Ok(self.list.clone())
    }
}

fn string_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// `accountLinks: false` is absent; otherwise the link is the fixture's `link`,
/// the default `user_1`/`org_1` link when the key is absent, or no link on `null`.
fn accounts_for(input: &Value) -> Option<MockAccounts> {
    if input["accountLinks"] == false {
        return None;
    }
    let link = match input.get("link") {
        None => Some(SenderLink {
            user_id: "user_1".to_owned(),
            org_id: Some("org_1".to_owned()),
            default_factory_project_id: None,
        }),
        Some(Value::Null) => None,
        Some(link) => Some(SenderLink {
            user_id: link["userId"].as_str().unwrap().to_owned(),
            org_id: link["orgId"].as_str().map(str::to_owned),
            default_factory_project_id: link["defaultFactoryProjectId"].as_str().map(str::to_owned),
        }),
    };
    Some(MockAccounts {
        link,
        throws: input["accountLinkThrows"] == true,
        set_default_calls: RefCell::new(0),
    })
}

/// `projects: false` is absent; an object gives its `existing` and `list`;
/// anything else is an empty directory.
fn projects_for(input: &Value) -> Option<MockProjects> {
    match input.get("projects") {
        Some(Value::Bool(false)) => None,
        Some(projects @ Value::Object(_)) => Some(MockProjects {
            existing: string_list(&projects["existing"]),
            list: string_list(&projects["list"]),
        }),
        _ => Some(MockProjects {
            existing: Vec::new(),
            list: Vec::new(),
        }),
    }
}

fn result_json(
    result: Result<factory_slack::slack_channel::ChannelResource, ChannelError>,
) -> Value {
    match result {
        Ok(resource) => json!({
            "ok": true,
            "resourceId": resource.resource_id,
            "startedSession": resource.started_session,
        }),
        Err(ChannelError::Rejected(message)) => json!({
            "ok": false,
            "kind": "ChannelSessionRejectedError",
            "message": message,
        }),
        Err(ChannelError::SessionStart(message)) => json!({
            "ok": false,
            "kind": "SlackSessionStartError",
            "message": message,
        }),
    }
}

#[test]
fn channel_resource_replay() {
    let mut count = 0;
    for line in FIXTURES.lines() {
        count += 1;
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let (result, log, accounts) = run_channel_resource_case(&case["input"]);
        assert_channel_resource_case(name, &case["expected"], result, &log, accounts.as_ref());
    }
    assert_eq!(count, 26);
}

/// Builds the mocks from a fixture input and runs the channel resolver once.
fn run_channel_resource_case(input: &Value) -> (Value, SharedLog, Option<MockAccounts>) {
    let log: SharedLog = Rc::new(RefCell::new(Log {
        existing_session: input["existingSession"].as_str().map(str::to_owned),
        create_throws: input["createThrows"] == true,
        ..Log::default()
    }));
    let accounts = accounts_for(input);
    let projects = projects_for(input);
    let sources: Vec<MockSource> = input["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|provider| MockSource {
            provider: provider.clone(),
            log: Rc::clone(&log),
        })
        .collect();
    let source_refs: Vec<&dyn SourceControl> = sources
        .iter()
        .map(|source| source as &dyn SourceControl)
        .collect();

    let thread_id = input["threadId"].as_str().unwrap_or("C1:1.5");
    let thread = ChannelThread {
        id: thread_id,
        is_dm: input["isDM"] == true,
    };
    let message = InboundMessage {
        author_user_id: input["message"]["userId"].as_str().unwrap().to_owned(),
        raw: input["message"]["raw"].clone(),
    };

    let result = resolve_channel_resource_id(
        "slack",
        &thread,
        &message,
        accounts
            .as_ref()
            .map(|accounts| accounts as &dyn AccountLinks),
        projects
            .as_ref()
            .map(|projects| projects as &dyn ProjectDirectory),
        &source_refs,
        || "<uuid>".to_owned(),
    );
    (result_json(result), log, accounts)
}

fn assert_channel_resource_case(
    name: &str,
    expected: &Value,
    result: Value,
    log: &SharedLog,
    accounts: Option<&MockAccounts>,
) {
    assert_eq!(result, expected["result"], "{name}: result");
    let log = log.borrow();
    assert_eq!(
        Value::Array(log.create.clone()),
        expected["create"],
        "{name}: create"
    );
    assert_eq!(
        Value::Array(log.get_for_branch.clone()),
        expected["getForBranch"],
        "{name}: getForBranch"
    );
    if let Some(accounts) = accounts {
        assert_eq!(
            *accounts.set_default_calls.borrow(),
            0,
            "{name}: the channel resolver never stamps a default factory"
        );
    }
}
