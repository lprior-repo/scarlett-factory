use std::cell::RefCell;
use std::error::Error;

use scarlett_runtime::integration_core::Failure;
use scarlett_runtime::integration_core::pull_request_head::{
    HeadInput, UpdateError, WorkItemCard, WorkItemStore, WorkItemUpdate, record_pull_request_head,
};
use scarlett_runtime::integration_core::subscription_session::{
    PrepareOutcome, RequestUser, SessionLookup, SessionRow, SubscriptionRef,
    TenantCredentialPrimer, prepare_session_run_context, subscription_run_context,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURES: &str = include_str!("fixtures/integration_core.jsonl");

fn rows() -> impl Iterator<Item = Result<Value, Box<dyn Error>>> {
    FIXTURES.lines().map(|line| Ok(serde_json::from_str(line)?))
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field {key}").into())
}

fn opt_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

struct FakeSessions {
    row: Option<SessionRow>,
    lookups: RefCell<usize>,
}

impl FakeSessions {
    fn new(row: Option<SessionRow>) -> Self {
        Self {
            row,
            lookups: RefCell::new(0),
        }
    }
}

impl SessionLookup for FakeSessions {
    fn get_by_session_id(&self, _session_id: &str) -> Result<Option<SessionRow>, Failure> {
        *self.lookups.borrow_mut() += 1;
        Ok(self.row.clone())
    }
}

#[derive(Default)]
struct RecordingPrimer {
    primed: RefCell<Vec<RequestUser>>,
}

impl TenantCredentialPrimer for RecordingPrimer {
    fn prime(&self, user: &RequestUser) -> Result<(), Failure> {
        self.primed.borrow_mut().push(user.clone());
        Ok(())
    }
}

fn session_row(value: &Value) -> Option<SessionRow> {
    if value.is_null() {
        return None;
    }
    Some(SessionRow {
        user_id: opt_str(value, "userId").map(str::to_owned),
        org_id: opt_str(value, "orgId").map(str::to_owned),
        project_repository_id: None,
    })
}

fn user_json(user: Option<&RequestUser>) -> Value {
    user.map_or(Value::Null, RequestUser::to_json)
}

#[test]
fn prepare_session_run_context_matches_fixtures() -> TestResult {
    for row in rows() {
        let row = row?;
        if str_field(&row, "fn")? != "prepare_session_run_context" {
            continue;
        }
        let input = &row["input"];
        let sessions = FakeSessions::new(session_row(&input["row"]));
        let primer = RecordingPrimer::default();
        let expected_org = input.get("expected_org").map(|value| value.as_str());
        let outcome = prepare_session_run_context(&sessions, &primer, "sess_1", expected_org)?;
        let (label, user) = match outcome {
            PrepareOutcome::Prepared(user) => ("prepared", Some(user)),
            PrepareOutcome::SessionNotFound => ("session-not-found", None),
            PrepareOutcome::OrganizationUnresolved => ("organization-unresolved", None),
            PrepareOutcome::OrganizationMismatch => ("organization-mismatch", None),
        };
        let expected = &row["expected"];
        assert_eq!(
            json!({ "outcome": label, "user": user_json(user.as_ref()) }),
            *expected,
            "prepare_session_run_context row {input}"
        );
    }
    Ok(())
}

#[test]
fn subscription_run_context_matches_fixtures() -> TestResult {
    for row in rows() {
        let row = row?;
        if str_field(&row, "fn")? != "subscription_run_context" {
            continue;
        }
        let input = &row["input"];
        let subscription = &input["subscription"];
        let data = &subscription["data"];
        let subscription_ref = SubscriptionRef {
            id: str_field(subscription, "id")?,
            org_id: opt_str(subscription, "orgId"),
            session_id: opt_str(subscription, "sessionId"),
            subscribed_by_user_id: opt_str(data, "subscribedByUserId"),
        };
        let sessions = FakeSessions::new(session_row(&input["row"]));
        let has_source_control = input["has_source_control"].as_bool().unwrap_or(false);
        let primer = RecordingPrimer::default();
        let lookup = if has_source_control {
            Some(&sessions as &dyn SessionLookup)
        } else {
            None
        };
        let user = subscription_run_context(&subscription_ref, lookup, &primer)?;
        let lookup_ran = *sessions.lookups.borrow() > 0;
        let expected = &row["expected"];
        assert_eq!(
            json!({ "lookup": lookup_ran, "user": user_json(user.as_ref()) }),
            *expected,
            "subscription_run_context row {input}"
        );
    }
    Ok(())
}

struct FakeStore {
    card: Option<WorkItemCard>,
    conflicts: RefCell<usize>,
    gets: RefCell<usize>,
    updates: RefCell<Vec<Value>>,
}

impl WorkItemStore for FakeStore {
    fn get(&self, _org_id: &str, _id: &str) -> Result<Option<WorkItemCard>, Failure> {
        *self.gets.borrow_mut() += 1;
        Ok(self.card.clone())
    }

    fn update(&self, update: &WorkItemUpdate) -> Result<(), UpdateError> {
        let mut remaining = self.conflicts.borrow_mut();
        if *remaining > 0 {
            *remaining -= 1;
            return Err(UpdateError::Conflict);
        }
        self.updates.borrow_mut().push(update.to_json());
        Ok(())
    }
}

fn card_from(value: &Value) -> Result<Option<WorkItemCard>, Box<dyn Error>> {
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(WorkItemCard {
        org_id: str_field(value, "orgId")?.to_owned(),
        id: str_field(value, "id")?.to_owned(),
        revision: value["revision"].as_i64().ok_or("missing revision")?,
        metadata: value.get("metadata").cloned().unwrap_or(Value::Null),
        work_item: value.get("workItem").cloned().unwrap_or(Value::Null),
    }))
}

#[test]
fn record_pull_request_head_matches_fixtures() -> TestResult {
    for row in rows() {
        let row = row?;
        if str_field(&row, "fn")? != "record_pull_request_head" {
            continue;
        }
        let input = &row["input"];
        let event = &input["input"];
        let store = FakeStore {
            card: card_from(&input["card"])?,
            conflicts: RefCell::new(input["conflicts"].as_u64().unwrap_or(0) as usize),
            gets: RefCell::new(0),
            updates: RefCell::new(Vec::new()),
        };
        let head = HeadInput {
            org_id: str_field(event, "orgId")?,
            id: str_field(event, "id")?,
            head_sha: str_field(event, "headSha")?,
            head_at: event.get("headAt").and_then(Value::as_i64),
            delivery_id: opt_str(event, "deliveryId"),
            owned_pull_request_number: event.get("ownedPullRequestNumber").and_then(Value::as_i64),
        };
        record_pull_request_head(&store, &head)?;
        let expected = &row["expected"];
        let actual = json!({
            "gets": *store.gets.borrow(),
            "updates": *store.updates.borrow(),
        });
        assert_eq!(actual, *expected, "record_pull_request_head row {input}");
    }
    Ok(())
}
