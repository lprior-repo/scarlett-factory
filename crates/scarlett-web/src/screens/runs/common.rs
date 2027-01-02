use dioxus::html::{Key, ModifiersInteraction};
use dioxus::prelude::*;

use super::client::{Api, ApiError, encode};
use super::model::{ActionResult, Run};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ViewState {
    #[default]
    Loading,
    Ready,
    Error,
}

#[component]
pub fn Loading(label: &'static str) -> Element {
    rsx! {
        div { class: "runs-loading", role: "status", aria_live: "polite",
            span { class: "runs-skeleton", aria_hidden: "true" }
            p { "{label}" }
        }
    }
}

#[component]
pub fn Failure(title: &'static str, message: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        section { class: "runs-error", role: "alert",
            h2 { "{title}" }
            p { "{message}" }
            button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
        }
    }
}

#[component]
pub fn RunLoadError(
    project: String,
    error: ApiError,
    run_id: String,
    on_retry: EventHandler<()>,
) -> Element {
    let (title, explanation) = match error.status {
        Some(401) => (
            "Sign in required",
            "Your session has expired or you are not signed in. Sign in to view this run.",
        ),
        Some(403) => (
            "Access denied",
            "You do not have permission to view this run in this project.",
        ),
        Some(404) => (
            "Run not found",
            "The run does not exist in this project, was deleted, or is not visible to you.",
        ),
        _ => (
            "Could not load run",
            "The server could not provide this run. Check the error and try again.",
        ),
    };
    let return_to = signin_return_to(&run_path(&project, &run_id));
    rsx! {
        section { class: "runs-error", role: "alert",
            h2 { "{title}" }
            p { "{explanation}" }
            p { "Run: {run_id}" }
            p { "{error.message}" }
            if error.status == Some(401) {
                a { href: format!("/dioxus/signin?returnTo={}", encode(&return_to)), "Sign in" }
            }
            button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
        }
    }
}

#[component]
pub fn Empty(title: &'static str, description: &'static str) -> Element {
    rsx! {
        section { class: "runs-empty",
            h2 { "{title}" }
            p { "{description}" }
        }
    }
}

#[component]
pub fn Notice(message: String, tone: &'static str) -> Element {
    rsx! {
        p { class: "runs-notice runs-notice-{tone}", role: if tone == "error" { "alert" } else { "status" }, aria_live: "polite", "{message}" }
    }
}

pub fn error_message(error: &ApiError, fallback: &'static str) -> String {
    let message = error.message.trim();
    if message.is_empty() {
        fallback.to_owned()
    } else {
        message.to_owned()
    }
}

pub fn action_message(error: &ApiError, action: &str) -> String {
    match error.status {
        Some(404) => "This run no longer exists.".to_owned(),
        Some(409) if error.code.as_deref() == Some("use_answer_endpoint") => {
            "Run is blocked on a question; answer the question first.".to_owned()
        }
        Some(409) => match action {
            "retry" => "Only terminal, non-archived runs can be retried.".to_owned(),
            "cancel" => "This run can no longer be cancelled.".to_owned(),
            "approve" | "deny" => "This run is no longer pending approval.".to_owned(),
            "archive" => "Only terminal runs can be archived.".to_owned(),
            "unarchive" => "Active runs can't be unarchived.".to_owned(),
            "delete" => "Active runs can't be deleted.".to_owned(),
            _ => error_message(error, "The run changed before this action completed."),
        },
        _ => format!(
            "Couldn't {action} the run right now. Try again. {}",
            error_message(error, "")
        )
        .trim_end()
        .to_owned(),
    }
}

pub fn signin_return_to(path: &str) -> String {
    path.strip_prefix("/dioxus").unwrap_or(path).to_owned()
}

pub fn run_path(project: &str, id: &str) -> String {
    format!(
        "/dioxus/factories/{}/flow/runs/{}",
        encode(project),
        encode(id)
    )
}

pub fn runs_path(project: &str) -> String {
    format!("/dioxus/factories/{}/flow/runs", encode(project))
}

pub fn preview_runs_path(project: &str) -> String {
    format!("/dioxus/factories/{}/flow/preview/runs", encode(project))
}

pub fn legacy_run_path(project: &str, id: &str, suffix: &str) -> String {
    format!(
        "/dioxus/factories/{}/runs/{}{}",
        encode(project),
        encode(id),
        suffix
    )
}

pub async fn copy_text(text: &str) -> Result<(), String> {
    copy_text_impl(text).await
}

#[cfg(target_arch = "wasm32")]
async fn copy_text_impl(text: &str) -> Result<(), String> {
    let promise = web_sys::window()
        .ok_or_else(|| "Clipboard is unavailable.".to_owned())?
        .navigator()
        .clipboard()
        .write_text(text);
    wasm_bindgen_futures::JsFuture::from(promise)
        .await
        .map(|_| ())
        .map_err(|error| format!("{error:?}"))
}

#[cfg(not(target_arch = "wasm32"))]
async fn copy_text_impl(_text: &str) -> Result<(), String> {
    Err("Clipboard is available in the browser build.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error_fixture(status: u16) -> Element {
        rsx! {
            RunLoadError {
                project: "project".to_owned(),
                error: ApiError::http(status, "request failed"),
                run_id: "run@1".to_owned(),
                on_retry: move |_| {},
            }
        }
    }

    #[test]
    fn mounted_run_paths_stay_separate_from_existing_run_detail() {
        assert_eq!(
            run_path("project", "run@1"),
            "/dioxus/factories/project/flow/runs/run%401"
        );
        assert_eq!(
            legacy_run_path("project", "run@1", "/files"),
            "/dioxus/factories/project/runs/run%401/files"
        );
    }

    #[test]
    fn signin_return_to_strips_only_the_router_prefix() {
        assert_eq!(
            signin_return_to("/dioxus/factories/project/flow/runs/run%401"),
            "/factories/project/flow/runs/run%401"
        );
        assert_eq!(signin_return_to("/factories/project"), "/factories/project");
    }

    #[test]
    fn run_load_errors_distinguish_auth_access_missing_and_server_failures() {
        for (status, expected) in [
            (401, "Sign in required"),
            (403, "Access denied"),
            (404, "Run not found"),
            (500, "Could not load run"),
        ] {
            let mut dom = VirtualDom::new_with_props(error_fixture, status);
            dom.rebuild_in_place();
            let html = dioxus_ssr::render(&dom);
            assert!(html.contains(expected), "{status}: {html}");
            if status == 401 {
                assert!(html.contains("/signin?returnTo="), "{html}");
                assert!(html.contains("project"), "{html}");
                assert!(!html.contains("returnTo=%2Fdioxus"), "{html}");
            } else {
                assert!(!html.contains("/signin?"), "{html}");
            }
        }
    }
}

#[component]
pub fn RunShell(
    project: String,
    run: Run,
    children: Element,
    notice: Option<ActionResult>,
    active: String,
    on_action: EventHandler<String>,
) -> Element {
    let base = run_path(&project, &run.id);
    let changes = run
        .diff
        .as_ref()
        .and_then(|diff| diff.summary.as_ref())
        .map_or(0, |summary| summary.files_changed);
    let title = run.title.clone();
    rsx! {
        main { class: "runs-run-shell",
            nav { class: "runs-breadcrumb", aria_label: "Breadcrumb",
                a { href: "{runs_path(&project)}", "Runs" }
                span { aria_hidden: "true", " / " }
                span { "{title}" }
            }
            header { class: "runs-run-header",
                div {
                    h1 { "{title}" }
                    p { class: "runs-run-id", "{run.id}" }
                }
                span { class: format!("runs-status runs-status-{}", run.status()), "{run.status()}" }
                if run.needs_approval() {
                    button { r#type: "button", disabled: notice.as_ref().is_some_and(|notice| notice.pending), onclick: move |_| on_action.call("approve".to_owned()),
                        {if notice.as_ref().is_some_and(|notice| notice.pending && notice.action == "approve") { "Approving…" } else { "Approve" }}
                    }
                }
            }
            dl { class: "runs-run-meta",
                div { dt { "Repository" } dd { "{run.repository_name()}" } }
                div { dt { "Workflow" } dd { "{run.workflow_name()}" } }
                div { dt { "Created" } dd { {super::model::display_timestamp(&run.timestamps.created_at)} } }
                if let Some(wall_time_ms) = super::model::run_duration(&run) {
                    div { dt { "Duration" } dd { "{super::model::duration(wall_time_ms)}" } }
                }
                if run.archived() {
                    div { dt { "Archived" } dd { {run.lifecycle.archived_at.as_deref().map(super::model::display_timestamp).unwrap_or_else(|| "Yes".to_owned())} } }
                }
            }
            if let Some(reason) = &run.lifecycle.status.reason {
                p { class: "runs-run-reason", "Reason: {reason}" }
            }
            nav { class: "runs-tabs", aria_label: "Run views",
                a { href: "{base}", aria_current: if active.is_empty() { "page" } else { "false" }, "Overview" }
                a { href: "{base}/stages", aria_current: if active == "stages" { "page" } else { "false" }, "Stages" }
                a { href: legacy_run_path(&project, &run.id, "/files"), aria_current: if active == "files" { "page" } else { "false" }, "Files Changed" if changes > 0 { span { class: "runs-badge", "{changes}" } } }
                a { href: "{base}/children", aria_current: if active == "children" { "page" } else { "false" }, "Children" if run.children_count > 0 { span { class: "runs-badge", "{run.children_count}" } } }
                a { href: "{base}/usage", aria_current: if active == "usage" { "page" } else { "false" }, "Usage" }
                a { href: legacy_run_path(&project, &run.id, "/report"), "Report" }
                Link { to: crate::Route::RunSource { project_id: project.clone(), run_id: run.id.clone() }, "Run source" }
                Link { to: crate::Route::RunAskRunApi { project_id: project.clone(), run_id: run.id.clone(), query: String::new() }, "Ask Scarlett" }
            }
            RunActions { project: project.clone(), run: run.clone(), notice: notice.clone(), on_action }
            if let Some(notice) = notice {
                if !notice.message.is_empty() {
                    if notice.error {
                        Notice { message: notice.message, tone: "error" }
                    } else {
                        Notice { message: notice.message, tone: "success" }
                    }
                }
            }
            {children}
        }
    }
}

#[component]
fn RunActions(
    project: String,
    run: Run,
    notice: Option<ActionResult>,
    on_action: EventHandler<String>,
) -> Element {
    let pending = notice.as_ref().is_some_and(|notice| notice.pending);
    let label = |action: &str, idle: &'static str, busy: &'static str| {
        if notice
            .as_ref()
            .is_some_and(|notice| notice.pending && notice.action == action)
        {
            busy
        } else {
            idle
        }
    };
    rsx! {
        div { class: "runs-actions", role: "group", aria_label: "Run actions",
            if run.sandbox.is_some() {
                button {
                    r#type: "button",
                    disabled: pending,
                    onclick: move |_| on_action.call("preview".to_owned()),
                    {label("preview", "Preview", "Opening…")}
                }
            }
            if run.can_cancel() {
                button {
                    r#type: "button",
                    disabled: pending,
                    onclick: move |_| on_action.call("cancel-confirm".to_owned()),
                    {label("cancel", "Cancel", "Cancelling…")}
                }
            }
            if run.can_retry() {
                button {
                    r#type: "button",
                    disabled: pending,
                    onclick: move |_| on_action.call("retry".to_owned()),
                    {label("retry", "Retry", "Creating run…")}
                }
            }
            if run.can_archive() {
                button {
                    r#type: "button",
                    disabled: pending,
                    onclick: move |_| on_action.call("archive".to_owned()),
                    {label("archive", "Archive", "Archiving…")}
                }
            }
            if run.can_unarchive() {
                button {
                    r#type: "button",
                    disabled: pending,
                    onclick: move |_| on_action.call("unarchive".to_owned()),
                    {label("unarchive", "Unarchive", "Restoring…")}
                }
            }
            if run.needs_approval() {
                button {
                    r#type: "button",
                    disabled: pending,
                    onclick: move |_| on_action.call("approve".to_owned()),
                    {label("approve", "Approve run", "Approving…")}
                }
                button {
                    r#type: "button",
                    disabled: pending,
                    onclick: move |_| on_action.call("deny-confirm".to_owned()),
                    {label("deny", "Deny", "Denying…")}
                }
            }
            if run.status() == "running" {
                button {
                    r#type: "button",
                    disabled: pending,
                    onclick: move |_| on_action.call("interrupt".to_owned()),
                    {label("interrupt", "Send interrupt", "Interrupting…")}
                }
            }
            if run.can_delete() {
                button {
                    r#type: "button",
                    disabled: pending,
                    onclick: move |_| on_action.call("delete-confirm".to_owned()),
                    {label("delete", "Delete", "Deleting…")}
                }
            }
            CopyRunIdButton { id: run.id.clone() }
        }
    }
}

#[component]
fn CopyRunIdButton(id: String) -> Element {
    let mut message = use_signal(|| None::<String>);
    rsx! {
        button { r#type: "button", onclick: move |_| {
            let id = id.clone();
            spawn(async move {
                message.set(Some(match copy_text(&id).await {
                    Ok(()) => "Run ID copied.".to_owned(),
                    Err(error) => error,
                }));
            });
        }, "Copy run ID" }
        if let Some(message) = message() {
            span { role: "status", "{message}" }
        }
    }
}

#[component]
pub fn TitleEditor(project: String, api: Api, run: Run, on_saved: EventHandler<Run>) -> Element {
    let mut editing = use_signal(|| false);
    let mut draft = use_signal(|| run.title.clone());
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let id = run.id.clone();
    let original = run.title.clone();
    let escape_draft = original.clone();
    rsx! {
        div { class: "runs-title-editor",
            if editing() {
                form {
                    onkeydown: move |event| {
                        if event.key() == Key::Escape && !busy() {
                            event.prevent_default();
                            editing.set(false);
                            draft.set(escape_draft.clone());
                            error.set(None);
                        }
                    },
                    onsubmit: move |event| {
                        event.prevent_default();
                        let title = draft().trim().to_owned();
                        if let Err(message) = super::model::valid_title(&title) {
                            error.set(Some(message.to_owned()));
                            return;
                        }
                        busy.set(true);
                        error.set(None);
                        let api = api.clone();
                        let project = project.clone();
                        let id = id.clone();
                        spawn(async move {
                            let result = api.update_title(&project, &id, &title).await;
                            busy.set(false);
                            match result {
                                Ok(run) => { editing.set(false); on_saved.call(run); }
                                Err(failure) => error.set(Some(action_message(&failure, "update title for"))),
                            }
                        });
                    },
                    label { r#for: "runs-run-title", "Run title" }
                    input { id: "runs-run-title", aria_label: "Run title", maxlength: 100, value: "{draft}", oninput: move |event| draft.set(event.value()) }
                    button { r#type: "submit", disabled: busy(), if busy() { "Saving…" } else { "Save" } }
                    button { r#type: "button", disabled: busy(), onclick: move |_| { editing.set(false); draft.set(original.clone()); error.set(None); }, "Cancel" }
                    p { "Press Enter to save · Esc to cancel" }
                }
                if let Some(message) = error() {
                    Notice { message, tone: "error" }
                }
            } else {
                h1 { "{run.title}" }
                button { r#type: "button", aria_label: "Edit run title", onclick: move |_| { draft.set(run.title.clone()); editing.set(true); }, "Edit run title" }
            }
        }
    }
}

#[component]
pub fn Steering(
    project: String,
    api: Api,
    run_id: String,
    enabled: bool,
    on_sent: EventHandler<ActionResult>,
) -> Element {
    let mut expanded = use_signal(|| false);
    let mut text = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let send = std::rc::Rc::new(move || {
        let mut busy = busy;
        let mut error = error;
        if !enabled || busy() {
            return;
        }
        let message = text();
        if let Err(problem) = super::model::valid_steering(&message) {
            error.set(Some(problem.to_owned()));
            return;
        }
        busy.set(true);
        error.set(None);
        let api = api.clone();
        let project = project.clone();
        let run_id = run_id.clone();
        spawn(async move {
            let result = api.steer(&project, &run_id, message.trim()).await;
            busy.set(false);
            match result {
                Ok(reply) => {
                    text.set(String::new());
                    let message = if reply.outcome == "pending" {
                        "Steer queued — will apply when an agent stage runs."
                    } else {
                        "Steer delivered."
                    };
                    on_sent.call(ActionResult::success("steer", message));
                }
                Err(failure) => error.set(Some(action_message(&failure, "steer"))),
            }
        });
    });
    let send_form = send.clone();
    let send_key = send.clone();
    rsx! {
        section { class: "runs-steering", aria_label: "Steer running agent",
            button { r#type: "button", aria_expanded: expanded(), aria_label: if expanded() { "Collapse Steer running agent" } else { "Expand Steer running agent" }, onclick: move |_| expanded.toggle(), "Steer running agent" }
            if expanded() {
                form {
                    onsubmit: move |event| {
                        event.prevent_default();
                        send_form();
                    },
                    label { r#for: "runs-steering-message", "Steering message" }
                    textarea {
                        id: "runs-steering-message",
                        aria_label: "Steering message",
                        placeholder: "Steer the agent…",
                        maxlength: 8192,
                        disabled: !enabled || busy(),
                        value: "{text}",
                        oninput: move |event| text.set(event.value()),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter
                                && !event.modifiers().shift()
                                && !event.is_composing()
                            {
                                event.prevent_default();
                                send_key();
                            }
                        },
                    }
                    button { r#type: "submit", disabled: !enabled || busy(), if busy() { "Sending…" } else { "Send" } }
                    p { "Press Enter to send. Press Shift+Enter for a new line." }
                }
                if let Some(message) = error() {
                    Notice { message, tone: "error" }
                }
            }
        }
    }
}
