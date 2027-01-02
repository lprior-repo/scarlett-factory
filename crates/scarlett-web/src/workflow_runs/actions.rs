use std::rc::Rc;

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::reads::{RunDetail, RunReadError, WORKFLOWS, WorkflowSegment, detail_path};
use crate::api::{ApiError, post_bare_for_project, post_for_project};
use crate::shell::ErrorNotice;

#[derive(Default)]
pub(super) struct Action {
    pending: Option<Rc<()>>,
    pub(super) error: Option<String>,
    unavailable: bool,
}

impl Action {
    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn available(&self) -> bool {
        !self.unavailable
    }

    pub(super) fn begin(&mut self) -> Option<Rc<()>> {
        if self.pending() || !self.available() {
            return None;
        }
        let ticket = Rc::new(());
        self.pending = Some(ticket.clone());
        self.error = None;
        Some(ticket)
    }

    pub(super) fn begin_start(&mut self, input: &str) -> Option<(Rc<()>, Value)> {
        if self.pending() || !self.available() {
            return None;
        }
        match crate::ui::parse_workflow_input(input) {
            Ok(input) => self.begin().map(|ticket| (ticket, input)),
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    pub(super) fn finish<T>(&mut self, ticket: &Rc<()>, result: Result<T, ApiError>) -> Option<T> {
        if !self
            .pending
            .as_ref()
            .is_some_and(|current| Rc::ptr_eq(current, ticket))
        {
            return None;
        }
        self.pending = None;
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                self.unavailable = matches!(
                    error,
                    ApiError::Http {
                        status: 405 | 501,
                        ..
                    } | ApiError::Http {
                        status: 404,
                        message: None
                    }
                );
                self.error = Some(error.to_string());
                None
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatedRun {
    run_id: WorkflowSegment,
}

#[derive(Deserialize)]
struct Acknowledgment {
    message: String,
}

pub(super) async fn prepare(
    workflow_id: &WorkflowSegment,
    project: &str,
) -> Result<WorkflowSegment, ApiError> {
    let response: CreatedRun = post_for_project(
        &format!("{WORKFLOWS}/{}/create-run", workflow_id.api_path()),
        &json!({}),
        Some(project),
    )
    .await?;
    Ok(response.run_id)
}

pub(super) async fn start(
    workflow_id: &WorkflowSegment,
    run_id: &WorkflowSegment,
    input: Value,
    project: &str,
) -> Result<(), ApiError> {
    let _: Acknowledgment = post_for_project(
        &format!(
            "{WORKFLOWS}/{}/start?runId={}",
            workflow_id.api_path(),
            run_id.api_path()
        ),
        &json!({"inputData": input}),
        Some(project),
    )
    .await?;
    Ok(())
}

pub(super) fn is_waiting_budget(status: Option<&str>) -> bool {
    matches!(
        status,
        Some("waiting-budget" | "waiting_budget" | "awaiting-budget" | "budget-waiting" | "awaiting-budget-approval")
    )
}

pub(super) fn active(status: Option<&str>) -> bool {
    matches!(
        status,
        Some("pending" | "running" | "waiting" | "suspended")
    ) || is_waiting_budget(status)
}

const MAX_POLL_ATTEMPTS: u32 = 180;
#[cfg(target_arch = "wasm32")]
const POLL_INTERVAL_MS: i32 = 2000;

pub(super) fn poll_exhausted(attempts: u32) -> bool {
    attempts >= MAX_POLL_ATTEMPTS
}

#[cfg_attr(not(target_arch = "wasm32"), expect(unused_mut, unused_variables))]
pub(super) async fn poll_active_runs(mut run: Resource<Result<Option<RunDetail>, RunReadError>>) {
    #[cfg(target_arch = "wasm32")]
    for attempts in 0..MAX_POLL_ATTEMPTS {
        let Some(window) = web_sys::window() else {
            return;
        };
        let timer = js_sys::Promise::new(&mut |resolve, reject| {
            if let Err(error) =
                window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, POLL_INTERVAL_MS)
            {
                let _ = reject.call1(&wasm_bindgen::JsValue::UNDEFINED, &error);
            }
        });
        if wasm_bindgen_futures::JsFuture::from(timer).await.is_err() {
            return;
        }
        if run.finished() {
            let still_active = matches!(
                &*run.peek(),
                Some(Ok(Some(detail))) if active(detail.status.as_deref())
            );
            if !still_active {
                return;
            }
            run.restart();
        }
        if poll_exhausted(attempts + 1) {
            return;
        }
    }
}

#[component]
pub(super) fn CancelRun(
    project: String,
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    allowed: bool,
    on_reload: EventHandler<()>,
) -> Element {
    let mut action = use_signal(Action::default);
    let mut acknowledgment = use_signal(|| None::<String>);
    let state = action.read();
    rsx! {
        if let Some(error) = &state.error {
            ErrorNotice { message: format!("Could not cancel run: {error}") }
        }
        if let Some(message) = &*acknowledgment.read() {
            p { role: "status", "{message}" }
        }
        if allowed && state.available() && acknowledgment.read().is_none() {
            button {
                r#type: "button",
                disabled: state.pending(),
                onclick: move |_| {
                    let Some(ticket) = action.write().begin() else { return; };
                    let path = format!("{}/cancel", detail_path(&workflow_id, &run_id));
                    let project = project.clone();
                    spawn(async move {
                        let result = post_bare_for_project::<Acknowledgment>(&path, Some(&project)).await;
                        if let Some(reply) = action.write().finish(&ticket, result) {
                            acknowledgment.set(Some(reply.message));
                            on_reload.call(());
                        }
                    });
                },
                if state.pending() { "Canceling…" } else { "Cancel run" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_budget_runs_are_active_and_polling_is_bounded() {
        assert!(is_waiting_budget(Some("waiting-budget")));
        assert!(is_waiting_budget(Some("awaiting-budget-approval")));
        assert!(active(Some("waiting-budget")));
        assert!(active(Some("running")));
        assert!(!active(Some("success")));
        assert!(!active(None));
        assert!(!poll_exhausted(0));
        assert!(!poll_exhausted(MAX_POLL_ATTEMPTS - 1));
        assert!(poll_exhausted(MAX_POLL_ATTEMPTS));
    }

    #[test]
    fn invalid_json_keeps_the_form_idle_and_corrected_input_can_submit() {
        let mut form = Action::default();
        assert!(form.begin_start("{broken").is_none());
        assert!(!form.pending());
        assert!(
            form.error
                .as_deref()
                .unwrap()
                .contains("Invalid JSON input")
        );
        assert_eq!(
            form.begin_start(r#"{"name":"Ada"}"#).unwrap().1,
            json!({"name":"Ada"})
        );
        assert!(form.error.is_none());
    }

    #[test]
    fn a_second_start_cannot_replace_the_in_flight_submission() {
        let mut form = Action::default();
        let first = form.begin_start("{}").unwrap().0;
        assert!(form.begin_start("null").is_none());
        assert_eq!(form.finish(&first, Ok("first run")), Some("first run"));
        assert!(form.begin_start("null").is_some());
    }

    #[test]
    fn previous_selection_cannot_navigate_or_clear_the_current_submission() {
        let old = Action::default().begin().unwrap();
        let mut selected = Action::default();
        let current = selected.begin().unwrap();
        assert_eq!(selected.finish(&old, Ok("old run")), None);
        assert!(selected.pending());
        assert_eq!(
            selected.finish(&current, Ok("selected run")),
            Some("selected run")
        );
    }

    #[test]
    fn server_rejection_is_not_success_and_an_unavailable_action_is_hidden() {
        let mut form = Action::default();
        let ticket = form.begin().unwrap();
        assert_eq!(
            form.finish::<()>(
                &ticket,
                Err(ApiError::Http {
                    status: 400,
                    message: Some("Workflow inputData does not match its schema".into()),
                })
            ),
            None
        );
        assert_eq!(
            form.error.as_deref(),
            Some("Workflow inputData does not match its schema (400)")
        );
        let retry = form.begin().unwrap();
        assert_eq!(
            form.finish::<()>(
                &retry,
                Err(ApiError::Http {
                    status: 501,
                    message: None
                })
            ),
            None
        );
        assert!(!form.available());
        assert!(form.begin().is_none());
    }
}
