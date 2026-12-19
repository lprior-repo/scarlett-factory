use std::error::Error;
use std::sync::Arc;

use scarlett_core::contracts::gitlab_webhook_request::{GitLabWebhookHeaders, ParsedGitLabWebhook};
use scarlett_runtime::gitlab::subscriptions::{
    Subscription, SubscriptionFields, SubscriptionStore,
};
use scarlett_runtime::gitlab::webhook::{
    FactoryEventIngest, ProcessError, ProcessGitLabWebhook, TargetErrorJournal, WebhookConsole,
    handle_gitlab_webhook,
};
use scarlett_runtime::gitlab::webhook_dispatch::NotificationSender;
use scarlett_runtime::integration_core::Failure;
use scarlett_runtime::integration_core::member_access::GitLabMemberAccess;
use scarlett_runtime::integration_core::session_resolve::{
    ControllerSession, NewSession, SessionController, ThreadRecord,
};
use scarlett_runtime::integration_core::subscription_session::{
    RequestUser, SessionLookup, SessionRow, TenantCredentialPrimer,
};
use scarlett_runtime::memory::org_seed::SessionState;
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

struct NoLookup;

impl SessionLookup for NoLookup {
    fn get_by_session_id(&self, _session_id: &str) -> Result<Option<SessionRow>, Failure> {
        Err(Failure("unused lookup".to_owned()))
    }
}

struct NoPrimer;

impl TenantCredentialPrimer for NoPrimer {
    fn prime(&self, _user: &RequestUser) -> Result<(), Failure> {
        Ok(())
    }
}

struct NoConsole;

impl WebhookConsole for NoConsole {
    fn info(&self, _message: &str, _rest: Vec<Value>) {}
    fn warn(&self, _message: &str) {}
}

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
