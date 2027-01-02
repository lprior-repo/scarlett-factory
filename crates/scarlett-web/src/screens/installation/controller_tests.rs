use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Wake, Waker};

use super::client::{ClientError, ClientFuture, Health, InstallClient};
use super::controller::{StepAction, StepKind, execute_step, local_redirect_path};
use super::model::{
    Finish, GithubManifest, GithubManifestInput, GithubOwner, LlmProviderInput, ObjectStorePayload,
    SandboxPayload, Session,
};

struct NoopWake;

impl Wake for NoopWake {
    fn wake(self: std::sync::Arc<Self>) {}
}

pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(std::sync::Arc::new(NoopWake));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

#[derive(Clone)]
struct FakeClient {
    calls: Rc<RefCell<Vec<String>>>,
    results: Rc<RefCell<VecDeque<Result<(), ClientError>>>>,
    session: Rc<RefCell<Option<Result<Session, ClientError>>>>,
    username: Rc<RefCell<Result<String, ClientError>>>,
    manifest: Rc<RefCell<Option<Result<GithubManifest, ClientError>>>>,
}

impl Default for FakeClient {
    fn default() -> Self {
        Self {
            calls: Rc::new(RefCell::new(Vec::new())),
            results: Rc::new(RefCell::new(VecDeque::new())),
            session: Rc::new(RefCell::new(None)),
            username: Rc::new(RefCell::new(Err(ClientError::Transport(
                "no username queued".into(),
            )))),
            manifest: Rc::new(RefCell::new(None)),
        }
    }
}

impl FakeClient {
    fn record(&self, call: String) -> Result<(), ClientError> {
        self.calls.borrow_mut().push(call);
        self.results.borrow_mut().pop_front().unwrap_or(Ok(()))
    }
}

impl FakeClient {
    fn new() -> Self {
        Self {
            username: Rc::new(RefCell::new(Ok("octocat".into()))),
            ..Self::default()
        }
    }
}

impl InstallClient for FakeClient {
    fn session<'a>(&'a self, _token: &'a str) -> ClientFuture<'a, Session> {
        Box::pin(async move {
            self.session
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Ok(Session::default()))
        })
    }

    fn save_server<'a>(&'a self, _token: &'a str, url: &'a str) -> ClientFuture<'a, ()> {
        Box::pin(async move { self.record(format!("server:{url}")) })
    }

    fn test_object_store<'a>(
        &'a self,
        _token: &'a str,
        _input: &'a ObjectStorePayload,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move { self.record("test-object-store".into()) })
    }

    fn save_object_store<'a>(
        &'a self,
        _token: &'a str,
        _input: &'a ObjectStorePayload,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move { self.record("save-object-store".into()) })
    }

    fn test_sandbox<'a>(
        &'a self,
        _token: &'a str,
        _input: &'a SandboxPayload,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move { self.record("test-sandbox".into()) })
    }

    fn save_sandbox<'a>(
        &'a self,
        _token: &'a str,
        _input: &'a SandboxPayload,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move { self.record("save-sandbox".into()) })
    }

    fn test_llm<'a>(
        &'a self,
        _token: &'a str,
        input: &'a LlmProviderInput,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move { self.record(format!("test-llm:{}", input.provider)) })
    }

    fn save_llm<'a>(
        &'a self,
        _token: &'a str,
        providers: &'a [LlmProviderInput],
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move { self.record(format!("save-llm:{}", providers.len())) })
    }

    fn test_github_token<'a>(
        &'a self,
        _token: &'a str,
        _github_token: &'a str,
    ) -> ClientFuture<'a, String> {
        Box::pin(async move {
            self.record("test-github".into())?;
            self.username.borrow().clone()
        })
    }

    fn save_github_token<'a>(
        &'a self,
        _token: &'a str,
        _github_token: &'a str,
        username: &'a str,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move { self.record(format!("save-github:{username}")) })
    }

    fn github_manifest<'a>(
        &'a self,
        _token: &'a str,
        _input: &'a GithubManifestInput,
    ) -> ClientFuture<'a, GithubManifest> {
        Box::pin(async move {
            self.record("manifest".into())?;
            self.manifest.borrow_mut().take().expect("manifest result")
        })
    }

    fn finish<'a>(&'a self, _token: &'a str) -> ClientFuture<'a, Finish> {
        Box::pin(async move {
            self.record("finish".into())?;
            Ok(Finish {
                status: "completing".into(),
                restart_url: "/".into(),
            })
        })
    }

    fn health(&self) -> ClientFuture<'static, Health> {
        Box::pin(async move {
            Ok(Health {
                status: 200,
                mode: Some("install".into()),
            })
        })
    }
}

#[test]
fn restart_redirects_accept_local_paths_and_http_urls() {
    assert_eq!(
        local_redirect_path(" /install/welcome ").as_deref(),
        Some("/install/welcome")
    );
    assert_eq!(
        local_redirect_path("https://example.com/").as_deref(),
        Some("https://example.com/")
    );
    assert_eq!(
        local_redirect_path("http://localhost:3000/install").as_deref(),
        Some("http://localhost:3000/install")
    );
    assert_eq!(local_redirect_path("https://"), None);
    assert_eq!(local_redirect_path("javascript://example.com"), None);
    assert_eq!(local_redirect_path("//example.com"), None);
    assert_eq!(local_redirect_path("relative"), None);
}

#[test]
fn object_store_test_failure_prevents_save_and_is_visible() {
    let client = FakeClient::new();
    client
        .results
        .borrow_mut()
        .push_back(Err(ClientError::Http {
            status: 422,
            detail: Some("Bucket denied".into()),
        }));
    let action = StepAction::new(
        StepKind::ObjectStore(
            ObjectStorePayload::Local {
                root: "/tmp/artifacts".into(),
            },
            true,
        ),
        "Failed to save object-store settings.",
    );
    let error = block_on(execute_step(&client, "token", &action)).unwrap_err();
    assert_eq!(error.message(action.fallback), "Bucket denied");
    assert_eq!(&*client.calls.borrow(), &["test-object-store"]);
}

#[test]
fn llm_tests_all_nonblank_providers_before_one_save() {
    let client = FakeClient::new();
    let providers = vec![
        LlmProviderInput {
            provider: "anthropic".into(),
            api_key: "value".into(),
        },
        LlmProviderInput {
            provider: "gemini".into(),
            api_key: "value".into(),
        },
    ];
    let action = StepAction::new(
        StepKind::Llm(providers, false),
        "Failed to save LLM settings.",
    );
    let outcome = block_on(execute_step(&client, "token", &action)).unwrap();
    assert_eq!(outcome.next, Some("/install/github"));
    let mut calls = client.calls.borrow().clone();
    calls.sort();
    assert_eq!(
        calls,
        ["save-llm:2", "test-llm:anthropic", "test-llm:gemini"]
    );
}

#[test]
fn github_token_is_tested_then_saved_with_the_returned_username() {
    let client = FakeClient::new();
    let action = StepAction::new(
        StepKind::GithubToken("github-secret".into()),
        "Failed to start GitHub setup.",
    );
    let outcome = block_on(execute_step(&client, "token", &action)).unwrap();
    assert_eq!(outcome.username.as_deref(), Some("octocat"));
    assert_eq!(
        &*client.calls.borrow(),
        &["test-github", "save-github:octocat"]
    );
}

#[test]
fn github_app_returns_a_handoff_without_navigation_or_session_refresh() {
    let client = FakeClient::new();
    *client.manifest.borrow_mut() = Some(Ok(GithubManifest {
        manifest: serde_json::json!({"name": "Scarlett"}),
        github_form_action: "https://github.com/settings/apps".into(),
        state: "state".into(),
    }));
    let input = GithubManifestInput {
        owner: GithubOwner::Personal,
        app_name: "Scarlett".into(),
        allowed_username: "octocat".into(),
    };
    let action = StepAction::new(StepKind::GithubApp(input), "Failed to start GitHub setup.");
    let outcome = block_on(execute_step(&client, "token", &action)).unwrap();
    assert_eq!(outcome.next, None);
    assert!(!outcome.refresh);
    assert_eq!(outcome.manifest.unwrap().state, "state");
}
