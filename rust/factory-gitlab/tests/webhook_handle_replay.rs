//! Replays `fixtures/webhook_handle.json`, captured from the original
//! `handleGitLabWebhook` (see `rust/MAP.md`, "factory-gitlab capture method").
//!
//! The direct route is the thin entrypoint: it authenticates the shared secret
//! and the `X-Gitlab-Token`, parses the delivery, then runs the shared
//! [`process_gitlab_webhook`](factory_gitlab::webhook::process_gitlab_webhook)
//! composition — the same supported-event gate, rule ingest and session
//! dispatch the Platform Connect handler runs. These cases pin the auth gate,
//! the `object_kind` gate, rule ingestion and ingest-failure propagation.
//!
//! Every case carries `controller = None` (the direct route's default
//! dependencies mount no controller), so dispatch is skipped and the remaining
//! ports are never exercised; they are wired to inert dummies to satisfy the
//! shared composition's bounds. Controller-mounted dispatch cases live in
//! `webhook_process.json`.
//!
//! ```text
//! cargo test -p factory-gitlab --test webhook_handle_replay
//! ```

use std::error::Error;
use std::sync::Arc;

use factory_gitlab::subscriptions::{Subscription, SubscriptionFields, SubscriptionStore};
use factory_gitlab::webhook::{
    FactoryEventIngest, ProcessError, ProcessGitLabWebhook, TargetErrorJournal, WebhookConsole,
    handle_gitlab_webhook,
};
use factory_gitlab::webhook_dispatch::NotificationSender;
use factory_integration_core::Failure;
use factory_integration_core::member_access::GitLabMemberAccess;
use factory_integration_core::session_resolve::{
    ControllerSession, NewSession, SessionController, ThreadRecord,
};
use factory_integration_core::subscription_session::{
    RequestUser, SessionLookup, SessionRow, TenantCredentialPrimer,
};
use mastra_contracts::gitlab_webhook_request::{GitLabWebhookHeaders, ParsedGitLabWebhook};
use mastra_memory::org_seed::SessionState;
use serde_json::{Map, Value};

#[derive(Default)]
struct Recorder {
    ingested: u64,
    fail_with: Option<String>,
}

impl FactoryEventIngest for Recorder {
    type Error = String;

    fn ingest(&mut self, _delivery: &ParsedGitLabWebhook) -> Result<(), String> {
        if let Some(message) = &self.fail_with {
            return Err(message.clone());
        }
        self.ingested += 1;
        Ok(())
    }
}

fn header<'a>(headers: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(Value::as_str)
}

/// Inert `SubscriptionStore`: never reached with `controller = None`.
struct NoStore;

impl SubscriptionStore for NoStore {
    type Error = Failure;
    fn list_by_target(&self, _target_key: &str) -> Result<Vec<Subscription>, Failure> {
        Err(Failure("unused store".to_owned()))
    }
    fn list_by_session(&self, _session_id: Option<&str>) -> Result<Vec<Subscription>, Failure> {
        Err(Failure("unused store".to_owned()))
    }
    fn list_by_thread(
        &self,
        _resource_id: &str,
        _thread_id: &str,
    ) -> Result<Vec<Subscription>, Failure> {
        Err(Failure("unused store".to_owned()))
    }
    fn create(&self, _fields: SubscriptionFields) -> Result<Subscription, Failure> {
        Err(Failure("unused store".to_owned()))
    }
    fn update_status(&self, _id: &str, _status: &str) -> Result<(), Failure> {
        Err(Failure("unused store".to_owned()))
    }
    fn delete(&self, _id: &str) -> Result<(), Failure> {
        Err(Failure("unused store".to_owned()))
    }
}

/// Inert member-access surface.
struct NoMembers;

impl GitLabMemberAccess for NoMembers {
    fn member_access_level(
        &self,
        _host: &str,
        _project_id: &str,
        _username: &str,
    ) -> Result<Option<i64>, Failure> {
        Err(Failure("unused member access".to_owned()))
    }
}

/// Inert session state; never reached with `controller = None`.
struct NoState;

impl SessionState for NoState {
    type Error = Failure;
    fn snapshot(&self) -> Map<String, Value> {
        Map::new()
    }
    fn set(&mut self, _updates: Map<String, Value>) -> Result<(), Failure> {
        Err(Failure("unused state".to_owned()))
    }
}

/// Inert controller/session pair; the `controller = None` field means neither
/// is ever called.
struct NoSession;

impl ControllerSession for NoSession {
    type State = NoState;
    fn thread_id(&self) -> String {
        String::new()
    }
    fn state(&mut self) -> Option<&mut NoState> {
        None
    }
    fn switch_thread(&mut self, _thread_id: &str, _user: &RequestUser) -> Result<(), Failure> {
        Err(Failure("unused session".to_owned()))
    }
}

impl NotificationSender for NoSession {
    fn send_notification_signal(
        &self,
        _signal: &Value,
        _user: &RequestUser,
    ) -> Result<(), Failure> {
        Err(Failure("unused session".to_owned()))
    }
}

struct NoController;

impl SessionController for NoController {
    type Session = NoSession;
    fn query_thread_by_id(&self, _thread_id: &str) -> Result<Option<ThreadRecord>, Failure> {
        Err(Failure("unused controller".to_owned()))
    }
    fn get_session(&self, _session_id: &str) -> Result<Option<NoSession>, Failure> {
        Err(Failure("unused controller".to_owned()))
    }
    fn create_session(&self, _session: NewSession<'_>) -> Result<NoSession, Failure> {
        Err(Failure("unused controller".to_owned()))
    }
}

/// Inert session lookup.
struct NoLookup;

impl SessionLookup for NoLookup {
    fn get_by_session_id(&self, _session_id: &str) -> Result<Option<SessionRow>, Failure> {
        Err(Failure("unused lookup".to_owned()))
    }
}

/// Inert tenant primer.
struct NoPrimer;

impl TenantCredentialPrimer for NoPrimer {
    fn prime(&self, _user: &RequestUser) -> Result<(), Failure> {
        Ok(())
    }
}

/// Inert console: the composition's diagnostics are not compared here.
struct NoConsole;

impl WebhookConsole for NoConsole {
    fn info(&self, _message: &str, _rest: Vec<Value>) {}
    fn warn(&self, _message: &str) {}
}

/// Inert target-error journal.
struct NoJournal;

impl TargetErrorJournal for NoJournal {
    fn journal(&self, _subscription: &Subscription, _error: &Failure) {}
}

#[test]
fn handle_fixtures_replay_original_outputs() -> Result<(), Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/webhook_handle.json"))?;
    let cases = fixture.as_array().ok_or("fixture is not an array")?;
    let mut checked = 0;

    for case in cases {
        let name = case["name"].as_str().ok_or("case name")?;
        let headers_map = case["headers"].as_object().ok_or("headers object")?;
        let secret = case["secret"].as_str().ok_or("secret")?;
        let body = case["body"].as_str().ok_or("body")?;
        let headers = GitLabWebhookHeaders {
            event: header(headers_map, "X-Gitlab-Event"),
            token: header(headers_map, "X-Gitlab-Token"),
            webhook_id: header(headers_map, "Webhook-Id"),
            idempotency_key: header(headers_map, "Idempotency-Key"),
            gitlab_webhook_uuid: header(headers_map, "X-Gitlab-Webhook-UUID"),
            gitlab_event_uuid: header(headers_map, "X-Gitlab-Event-UUID"),
            instance: header(headers_map, "X-Gitlab-Instance"),
        };
        let mut recorder = Recorder {
            fail_with: case["ingestFails"].as_str().map(str::to_owned),
            ..Recorder::default()
        };
        let has_ingester = case["ingester"].as_bool().ok_or("ingester flag")?;
        let store = NoStore;
        let members: Arc<dyn GitLabMemberAccess> = Arc::new(NoMembers);
        let lookup = NoLookup;
        let primer = NoPrimer;
        let mut console = NoConsole;
        let mut journal = NoJournal;
        let mut webhook = ProcessGitLabWebhook {
            ingest: has_ingester.then_some(&mut recorder),
            controller: None::<&NoController>,
            store: &store,
            member_access: Arc::clone(&members),
            sessions: &lookup,
            primer: &primer,
            console: &mut console,
        };
        let result =
            handle_gitlab_webhook(secret, headers, body.as_bytes(), &mut webhook, &mut journal);
        // The composition holds `&mut recorder` for the webhook's lifetime;
        // dropping it releases the borrow so the ingest count is readable.
        drop(webhook);

        if let Some(expected_error) = case["expect"]["error"].as_str() {
            let actual = result.err().map(|error| match error {
                ProcessError::Ingest(message) => message,
                ProcessError::Dispatch(dispatch) => format!("{dispatch:?}"),
            });
            assert_eq!(actual.as_deref(), Some(expected_error), "{name}");
        } else {
            let outcome = result.map_err(|error| format!("{name}: ingest error {error:?}"))?;
            let expected_status = case["expect"]["status"].as_u64().ok_or("status")?;
            assert_eq!(
                u64::from(outcome.status()),
                expected_status,
                "{name}: status"
            );
            assert_eq!(outcome.body(), case["expect"]["body"], "{name}: body");
        }
        let expected_ingested = case["ingested"].as_u64().ok_or("ingested count")?;
        assert_eq!(recorder.ingested, expected_ingested, "{name}: ingested");
        checked += 1;
    }
    assert_eq!(checked, cases.len());
    Ok(())
}
