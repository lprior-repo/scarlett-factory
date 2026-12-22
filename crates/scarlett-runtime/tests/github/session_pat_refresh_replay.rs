use scarlett_runtime::github::session_pat_refresh::{
    GithubSessionPatProvider, GithubSessionPatTarget, PatKind, refresh_github_token,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::error::Error;
use std::sync::{Arc, Mutex};

const FIXTURE: &str = include_str!("fixtures/session_pat_refresh_capture.jsonl");
const RESOLVER_CONTEXT_KEY: &str = "factoryGithubTokenInjectorResolver";
const INJECTOR_CONTEXT_KEY: &str = "factoryGithubTokenInjector";
const TARGET_CONTEXT_KEY: &str = "factoryGithubRefreshTarget";
const PAT_KIND_CONTEXT_KEY: &str = "factoryGithubPatKind";
const PAT_SETTINGS_USER_ID: &str = "__github_org_settings__";
const MISSING_WORKSPACE: &str =
    "GitHub token refresh requires an active Factory sandbox workspace.";

type TestResult = Result<(), Box<dyn Error>>;
type EventLog = Arc<Mutex<Vec<Value>>>;
type Injector = Box<dyn FnOnce(String, Option<bool>) -> Result<(), String> + Send>;

fn record(events: &EventLog, event: Value) {
    match events.lock() {
        Ok(mut stored) => stored.push(event),
        Err(poisoned) => poisoned.into_inner().push(event),
    }
}

fn observed_events(events: &EventLog) -> Vec<Value> {
    match events.lock() {
        Ok(stored) => stored.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

#[derive(Deserialize)]
struct Scenario {
    scenario: String,
    given: Given,
    when: When,
    then: Then,
}

#[derive(Deserialize)]
struct Given {
    request: Request,
    provider: ProviderFixture,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    injector_mode: InjectorMode,
    target: Option<TargetFixture>,
    pat_kind: String,
    has_mint: bool,
    mint_token: Option<String>,
    mint_error: Option<String>,
    injector_error: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum InjectorMode {
    Direct,
    Missing,
    ResolverNone,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TargetFixture {
    org_id: String,
    repository_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderFixture {
    settings: Option<Settings>,
    settings_error: Option<String>,
    repository_token: Option<String>,
    repository_error: Option<String>,
    repository_access: Option<RepositoryAccessFixture>,
}

#[derive(Deserialize)]
struct RepositoryAccessFixture {
    authorization: Option<AuthorizationFixture>,
}

#[derive(Deserialize)]
struct AuthorizationFixture {
    token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    pat: Option<String>,
    reviewer_pat: Option<String>,
}

#[derive(Deserialize)]
struct When {
    operation: String,
}

#[derive(Deserialize)]
struct Then {
    events: Vec<Value>,
    result: Value,
}

struct FakeProvider {
    events: EventLog,
    settings: Option<Settings>,
    settings_error: bool,
    repository_token: Option<String>,
    repository_error: Option<String>,
}

impl GithubSessionPatProvider for FakeProvider {
    type Token = String;
    type Error = String;

    async fn get_github_pat(
        &self,
        organization_id: &str,
        pat_kind: PatKind,
    ) -> Option<Self::Token> {
        record(
            &self.events,
            json!([
                "settings.get",
                organization_id.to_owned(),
                PAT_SETTINGS_USER_ID
            ]),
        );
        if self.settings_error {
            return None;
        }
        let settings = self.settings.as_ref();
        let token = match pat_kind {
            PatKind::Reviewer => settings.and_then(|settings| {
                present(settings.reviewer_pat.as_deref())
                    .or_else(|| present(settings.pat.as_deref()))
            }),
            PatKind::Default => settings.and_then(|settings| present(settings.pat.as_deref())),
        };
        token.map(str::to_owned)
    }

    async fn get_repository_access(
        &self,
        organization_id: &str,
        repository_id: &str,
    ) -> Result<Option<Self::Token>, Self::Error> {
        record(
            &self.events,
            json!(["repository.access", organization_id, repository_id]),
        );
        match self.repository_error.as_deref() {
            Some(error) => Err(error.to_owned()),
            None => Ok(self.repository_token.clone()),
        }
    }
}

fn present(token: Option<&str>) -> Option<&str> {
    token.filter(|value| !value.is_empty())
}

fn fixture_injector(events: EventLog, error: Option<String>) -> Injector {
    Box::new(move |token, is_pat| {
        let mut event = vec![json!("inject"), json!(token)];
        if let Some(is_pat) = is_pat {
            event.push(json!(is_pat));
        }
        record(&events, Value::Array(event));
        match error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    })
}

fn load_scenario(name: &str) -> Result<Scenario, Box<dyn Error>> {
    let scenarios = FIXTURE
        .lines()
        .map(serde_json::from_str::<Scenario>)
        .collect::<Result<Vec<_>, _>>()?;
    scenarios
        .into_iter()
        .find(|scenario| scenario.scenario == name)
        .ok_or_else(|| {
            Box::new(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("capture has no scenario named {name}"),
            )) as Box<dyn Error>
        })
}

async fn replay_named(name: &str) -> TestResult {
    let Scenario {
        scenario,
        given,
        when,
        then,
    } = load_scenario(name)?;
    assert_eq!(when.operation, "github_refresh_token", "{scenario}");
    let events = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider {
        events: events.clone(),
        settings: given.provider.settings,
        settings_error: given.provider.settings_error.is_some(),
        repository_token: given
            .provider
            .repository_access
            .and_then(|access| access.authorization)
            .map(|authorization| authorization.token)
            .or(given.provider.repository_token),
        repository_error: given.provider.repository_error,
    };
    let request = &given.request;
    let injector_mode = request.injector_mode;
    let injector_error = request.injector_error.clone();
    let require_events = events.clone();
    let injector_events = events.clone();
    let require_injector = move || {
        record(
            &require_events,
            json!(["context.get", RESOLVER_CONTEXT_KEY]),
        );
        match injector_mode {
            InjectorMode::Direct => {
                record(
                    &require_events,
                    json!(["context.get", INJECTOR_CONTEXT_KEY]),
                );
                Ok(Some(fixture_injector(injector_events, injector_error)))
            }
            InjectorMode::Missing => {
                record(
                    &require_events,
                    json!(["context.get", INJECTOR_CONTEXT_KEY]),
                );
                Err(MISSING_WORKSPACE.to_owned())
            }
            InjectorMode::ResolverNone => {
                record(&require_events, json!(["resolver"]));
                Ok(None)
            }
        }
    };
    let mint_events = events.clone();
    let mint_token = request.mint_token.clone();
    let mint_error = request.mint_error.clone();
    let mint = move || async move {
        record(&mint_events, json!(["mint"]));
        match mint_error {
            Some(error) => Err(error),
            None => mint_token.ok_or_else(|| "fixture mint token missing".to_owned()),
        }
    };
    let mint_action = if request.has_mint { Some(mint) } else { None };
    let target_events = events.clone();
    let get_target = move || {
        record(&target_events, json!(["context.get", TARGET_CONTEXT_KEY]));
        request.target.as_ref().map(|target| {
            GithubSessionPatTarget::new(
                target.org_id.as_str(),
                target.repository_id.as_str(),
                mint_action,
            )
        })
    };
    let kind_events = events.clone();
    let get_pat_kind = move || {
        record(&kind_events, json!(["context.get", PAT_KIND_CONTEXT_KEY]));
        match request.pat_kind.as_str() {
            "reviewer" => PatKind::Reviewer,
            _ => PatKind::Default,
        }
    };
    let result = refresh_github_token(require_injector, get_target, get_pat_kind, &provider).await;
    let effect_result = result.map_err(|error| error.to_string());
    assert_eq!(
        observed_events(&events).as_slice(),
        then.events.as_slice(),
        "{scenario}"
    );
    match effect_result {
        Ok(()) => assert_eq!(
            then.result,
            json!({"status": "ok", "toolResult": {"refreshed": true}}),
            "{scenario}"
        ),
        Err(message) => assert_eq!(
            then.result,
            json!({"status": "error", "message": message}),
            "{scenario}"
        ),
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_missing_registration_precedes_target_selection() -> TestResult {
    replay_named("missing_registration_precedes_target_selection").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_missing_target_stops_before_pat_lookup() -> TestResult {
    replay_named("missing_target_stops_before_pat_lookup").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_reviewer_pat_preempts_mint_and_repository_access() -> TestResult {
    replay_named("reviewer_pat_preempts_mint_and_repository_access").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_pat_storage_failure_falls_back_to_target_mint() -> TestResult {
    replay_named("pat_storage_failure_falls_back_to_target_mint").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_mint_failure_is_propagated() -> TestResult {
    replay_named("mint_failure_is_propagated").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_repository_access_token_is_injected_after_pat_miss() -> TestResult {
    replay_named("repository_access_token_is_injected_after_pat_miss").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_repository_provider_failure_is_propagated() -> TestResult {
    replay_named("repository_provider_failure_is_propagated").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_repository_access_without_token_is_rejected() -> TestResult {
    replay_named("repository_access_without_token_is_rejected").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_resolver_without_injector_fails_at_invocation() -> TestResult {
    replay_named("resolver_without_injector_fails_at_invocation").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_injector_failure_is_propagated() -> TestResult {
    replay_named("injector_failure_is_propagated").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_repository_access_empty_token_is_rejected() -> TestResult {
    replay_named("repository_access_empty_token_is_rejected").await
}

#[tokio::test(flavor = "current_thread")]
async fn scenario_empty_target_mint_token_remains_injectable() -> TestResult {
    replay_named("empty_target_mint_token_remains_injectable").await
}
