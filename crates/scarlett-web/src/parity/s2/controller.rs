use std::cell::Cell;
use std::rc::Rc;

use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use dioxus::router::Navigator;
use futures::future::{Either, join_all, select};

use super::client::{ClientError, InstallClient};
use super::model::{GithubManifest, LlmProviderInput, State, should_redirect_after_health_poll};
use super::{InstallScreen, next_path};

struct PollingGuard(Rc<Cell<bool>>);

impl Drop for PollingGuard {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

fn spawn_forever(future: impl std::future::Future<Output = ()> + 'static) {
    spawn(future);
}

pub trait InstallNav {
    fn push(&self, path: &'static str);
    fn replace(&self, path: &'static str);
}

#[derive(Clone, Copy)]
pub struct RouterNav(pub Navigator);

impl InstallNav for RouterNav {
    fn push(&self, path: &'static str) {
        let _ = self.0.push(path);
    }

    fn replace(&self, path: &'static str) {
        let _ = self.0.replace(path);
    }
}

#[derive(Clone)]
pub struct InstallController {
    pub state: Signal<State>,
    pub client: Rc<dyn InstallClient>,
    nav: Rc<dyn InstallNav>,
    polling: Rc<Cell<bool>>,
}

impl InstallController {
    pub fn new(
        state: Signal<State>,
        client: Rc<dyn InstallClient>,
        nav: Rc<dyn InstallNav>,
    ) -> Self {
        Self {
            state,
            client,
            nav,
            polling: Rc::new(Cell::new(false)),
        }
    }

    pub fn push(&self, path: &'static str) {
        self.nav.push(path);
    }

    pub fn replace(&self, path: &'static str) {
        self.nav.replace(path);
    }

    pub fn initialize(&mut self) {
        if self.state.peek().token.is_some() || self.state.peek().loading {
            return;
        }
        let (values, sanitized) =
            super::model::consume_query_parameters(&current_url(), &["token", "error"]);
        let mut values = values.into_iter();
        let token = values.next().flatten().filter(|token| !token.is_empty());
        let error = values.next().flatten();
        if sanitized != current_url() {
            replace_history(&sanitized);
        }
        if let Some(error) = error {
            self.state.write().save_error = Some(super::model::github_callback_error(&error));
        }
        if let Some(token) = token {
            self.begin_session(Some(token));
        } else {
            let stored = read_stored_token();
            if stored.is_some() {
                self.begin_session(stored);
            }
        }
    }

    pub fn begin_session(&mut self, token: Option<String>) {
        if let Some(token) = &token {
            persist_token(token);
        }
        self.state.write().begin_session(token.clone());
        let Some(token) = token else { return };
        let client = self.client.clone();
        let mut state = self.state;
        spawn_forever(async move {
            match client.session(&token).await {
                Ok(session) => state.write().hydrate(token, session),
                Err(error) => state
                    .write()
                    .session_failed(error.message("install session request failed")),
            }
        });
    }

    pub fn submit_manual_token(&mut self) {
        let token = self.state.read().manual_token.trim().to_string();
        if token.is_empty() {
            self.state.write().session_error =
                Some("Paste the install token from the server logs.".into());
            return;
        }
        self.begin_session(Some(token));
    }

    pub fn retry_session(&mut self) {
        let token = self.state.read().token.clone().or_else(read_stored_token);
        self.begin_session(token);
    }

    pub fn submit_current(&mut self, screen: InstallScreen) {
        let action = {
            let state = self.state.read();
            match screen {
                InstallScreen::Server => state.validate_server().map_or_else(
                    || {
                        Ok(StepAction::new(
                            StepKind::Server(state.canonical_url.trim().into()),
                            "Failed to save server settings.",
                        ))
                    },
                    |error| Err(error),
                ),
                InstallScreen::ObjectStore => state.object_store.validation_error().map_or_else(
                    || {
                        let test =
                            state.object_store.provider == super::model::ObjectStoreProvider::S3;
                        Ok(StepAction::new(
                            StepKind::ObjectStore(state.object_store.payload(), test),
                            "Failed to save object-store settings.",
                        ))
                    },
                    Err,
                ),
                InstallScreen::Sandbox => state.sandbox.validation_error().map_or_else(
                    || {
                        let test = state.sandbox.provider == super::model::SandboxProvider::Daytona;
                        Ok(StepAction::new(
                            StepKind::Sandbox(state.sandbox.payload(), test),
                            "Failed to save sandbox settings.",
                        ))
                    },
                    Err,
                ),
                InstallScreen::Llm => state.validate_llm().map_or_else(
                    || {
                        Ok(StepAction::new(
                            StepKind::Llm(state.provider_inputs(), false),
                            "Failed to save LLM settings.",
                        ))
                    },
                    Err,
                ),
                InstallScreen::Github => match state.github.validation_error() {
                    Some(error) => Err(error),
                    None => match state.github.strategy {
                        super::model::GithubStrategyForm::Token => Ok(StepAction::new(
                            StepKind::GithubToken(state.github.token.trim().into()),
                            "Failed to start GitHub setup.",
                        )),
                        super::model::GithubStrategyForm::App => {
                            match state.github.manifest_input() {
                                Some(input) => Ok(StepAction::new(
                                    StepKind::GithubApp(input),
                                    "Failed to start GitHub setup.",
                                )),
                                None => Err(super::model::ValidationError::new(
                                    "Complete the GitHub App settings before continuing.",
                                    "github_app_name",
                                )),
                            }
                        }
                    },
                },
                _ => return,
            }
        };
        match action {
            Ok(action) => self.submit_step(action),
            Err(error) => {
                self.state.write().save_error = Some(error.message.into());
                super::model::focus_field(error.field);
            }
        }
    }

    pub fn skip_llm(&mut self) {
        self.submit_step(StepAction::new(
            StepKind::Llm(Vec::new(), true),
            "Failed to save LLM settings.",
        ));
    }

    pub fn submit_step(&mut self, action: StepAction) {
        if self.state.read().submitting {
            return;
        }
        let Some(token) = self.state.read().token.clone() else {
            self.state.write().save_error = Some("Install token is required.".into());
            return;
        };
        {
            let mut state = self.state.write();
            state.submitting = true;
            state.save_error = None;
        }
        let client = self.client.clone();
        let mut controller = self.clone();
        spawn_forever(async move {
            let result = execute_step(client.as_ref(), &token, &action).await;
            match result {
                Ok(outcome) => {
                    if let Some(username) = outcome.username {
                        controller.state.write().github.username = username;
                    }
                    if let Some(manifest) = outcome.manifest {
                        submit_github_manifest(
                            &manifest.github_form_action,
                            &manifest.manifest,
                            &manifest.state,
                        );
                    } else {
                        if outcome.refresh {
                            match client.session(&token).await {
                                Ok(session) => controller.state.write().hydrate(token, session),
                                Err(error) => {
                                    controller.state.write().save_error =
                                        Some(error.message("Failed to refresh install session."));
                                    controller.state.write().submitting = false;
                                    return;
                                }
                            }
                        }
                        if let Some(next) = outcome.next {
                            controller.nav.push(next);
                        }
                    }
                }
                Err(error) => {
                    controller.state.write().save_error = Some(error.message(action.fallback))
                }
            }
            controller.state.write().submitting = false;
        });
    }

    pub fn submit_finish(&mut self) {
        if self.state.read().submitting {
            return;
        }
        let Some(token) = self.state.read().token.clone() else {
            self.state.write().save_error = Some("Install token is required.".into());
            return;
        };
        {
            let mut state = self.state.write();
            state.submitting = true;
            state.save_error = None;
        }
        let client = self.client.clone();
        let mut controller = self.clone();
        spawn_forever(async move {
            match client.finish(&token).await {
                Ok(finish) => {
                    controller.state.write().finish = Some(finish);
                    controller.nav.push("/install/finishing");
                }
                Err(error) => {
                    controller.state.write().save_error =
                        Some(error.message("Install finish request failed"))
                }
            }
            controller.state.write().submitting = false;
        });
    }

    pub fn start_health_polling(&mut self) {
        if self.state.peek().finish.is_none() || self.polling.replace(true) {
            return;
        }
        let client = self.client.clone();
        let mut controller = self.clone();
        let polling = self.polling.clone();
        spawn_forever(async move {
            let _guard = PollingGuard(polling);
            let poll = {
                let mut controller = controller.clone();
                async move {
                    loop {
                        if let Ok(health) = client.bounded_health(2_000).await {
                            if should_redirect_after_health_poll(
                                health.status,
                                health.mode.as_deref(),
                            ) {
                                let path =
                                    controller.state.read().finish.as_ref().and_then(|finish| {
                                        local_redirect_path(&finish.restart_url)
                                    });
                                if let Some(path) = path {
                                    redirect_to(&path);
                                } else {
                                    controller.state.write().timed_out = true;
                                }
                                return;
                            }
                        }
                        gloo_timers::future::TimeoutFuture::new(1_000).await;
                    }
                }
            };
            futures::pin_mut!(poll);
            let deadline = gloo_timers::future::TimeoutFuture::new(30_000);
            if let Either::Right(((), _)) = select(poll, deadline).await {
                controller.state.write().timed_out = true;
            }
        });
    }
}

#[derive(Clone, Debug)]
pub struct StepAction {
    pub kind: StepKind,
    pub next: Option<&'static str>,
    pub fallback: &'static str,
}

impl StepAction {
    pub fn new(kind: StepKind, fallback: &'static str) -> Self {
        let next = match kind {
            StepKind::Server(_) => next_path(InstallScreen::Server),
            StepKind::ObjectStore(_, _) => next_path(InstallScreen::ObjectStore),
            StepKind::Sandbox(_, _) => next_path(InstallScreen::Sandbox),
            StepKind::Llm(_, _) => next_path(InstallScreen::Llm),
            StepKind::GithubToken(_) | StepKind::GithubApp(_) => next_path(InstallScreen::Github),
        };
        Self {
            kind,
            next,
            fallback,
        }
    }
}

#[derive(Clone, Debug)]
pub enum StepKind {
    Server(String),
    ObjectStore(super::model::ObjectStorePayload, bool),
    Sandbox(super::model::SandboxPayload, bool),
    Llm(Vec<LlmProviderInput>, bool),
    GithubToken(String),
    GithubApp(super::model::GithubManifestInput),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StepOutcome {
    pub next: Option<&'static str>,
    pub refresh: bool,
    pub username: Option<String>,
    pub manifest: Option<GithubManifest>,
}

pub fn local_redirect_path(restart_url: &str) -> Option<String> {
    let url = restart_url.trim();
    if url.is_empty() || url.chars().any(char::is_whitespace) {
        return None;
    }
    if url.starts_with('/') && !url.starts_with("//") {
        return Some(url.to_string());
    }
    let (scheme, remainder) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = remainder.split(['/', '?', '#']).next()?;
    (!authority.is_empty() && !authority.contains('@')).then(|| url.to_string())
}

pub async fn execute_step(
    client: &dyn InstallClient,
    token: &str,
    action: &StepAction,
) -> Result<StepOutcome, ClientError> {
    let mut outcome = StepOutcome {
        next: action.next,
        refresh: true,
        ..StepOutcome::default()
    };
    match &action.kind {
        StepKind::Server(url) => client.save_server(token, url).await?,
        StepKind::ObjectStore(payload, test) => {
            if *test {
                client.test_object_store(token, payload).await?;
            }
            client.save_object_store(token, payload).await?;
        }
        StepKind::Sandbox(payload, test) => {
            if *test {
                client.test_sandbox(token, payload).await?;
            }
            client.save_sandbox(token, payload).await?;
        }
        StepKind::Llm(providers, skip) => {
            if *skip {
                client.save_llm(token, &[]).await?;
            } else {
                let results = join_all(
                    providers
                        .iter()
                        .map(|provider| client.test_llm(token, provider)),
                )
                .await;
                if let Some(error) = results.into_iter().find_map(Result::err) {
                    return Err(error);
                }
                client.save_llm(token, providers).await?;
            }
        }
        StepKind::GithubToken(github_token) => {
            let username = client.test_github_token(token, github_token).await?;
            client
                .save_github_token(token, github_token, &username)
                .await?;
            outcome.username = Some(username);
        }
        StepKind::GithubApp(input) => {
            outcome.manifest = Some(client.github_manifest(token, input).await?);
            outcome.refresh = false;
            outcome.next = None;
        }
    }
    Ok(outcome)
}

#[cfg(target_arch = "wasm32")]
fn current_url() -> String {
    web_sys::window()
        .map(|window| window.location().href().unwrap_or_default())
        .unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
fn current_url() -> String {
    String::new()
}

#[cfg(target_arch = "wasm32")]
fn redirect_to(url: &str) {
    if let Some(window) = web_sys::window() {
        let _ = window.location().set_href(url);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn redirect_to(_url: &str) {}

#[cfg(target_arch = "wasm32")]
fn replace_history(url: &str) {
    if let Some(history) = web_sys::window().and_then(|window| window.history().ok()) {
        let _ = history.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(url));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn replace_history(_url: &str) {}

#[cfg(target_arch = "wasm32")]
fn persist_token(token: &str) {
    if let Some(storage) =
        web_sys::window().and_then(|window| window.session_storage().ok().flatten())
    {
        let _ = storage.set_item("scarlett-install-token", token);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn persist_token(_token: &str) {}

#[cfg(target_arch = "wasm32")]
fn read_stored_token() -> Option<String> {
    web_sys::window()
        .and_then(|window| window.session_storage().ok().flatten())
        .and_then(|storage| storage.get_item("scarlett-install-token").ok().flatten())
        .filter(|token| !token.is_empty())
}

#[cfg(not(target_arch = "wasm32"))]
fn read_stored_token() -> Option<String> {
    None
}

#[cfg(target_arch = "wasm32")]
fn submit_github_manifest(action: &str, manifest: &serde_json::Value, state: &str) {
    use wasm_bindgen::JsCast;
    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return;
    };
    let Ok(form) = document.create_element("form") else {
        return;
    };
    let _ = form.set_attribute("method", "post");
    let _ = form.set_attribute("action", action);
    let _ = form.set_attribute("style", "display:none");
    for (name, value) in [("manifest", manifest.to_string()), ("state", state.into())] {
        let Ok(input) = document.create_element("input") else {
            continue;
        };
        let _ = input.set_attribute("type", "hidden");
        let _ = input.set_attribute("name", name);
        let _ = input.set_attribute("value", &value);
        let _ = form.append_child(&input);
    }
    if let Some(body) = document.body() {
        let _ = body.append_child(&form);
    }
    if let Some(form) = form.dyn_ref::<web_sys::HtmlFormElement>() {
        form.submit();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn submit_github_manifest(_action: &str, _manifest: &serde_json::Value, _state: &str) {}
