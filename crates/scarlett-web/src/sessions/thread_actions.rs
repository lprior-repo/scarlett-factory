use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{
    api::{self, ApiError},
    routes::Route,
    shell::ErrorNotice,
};

#[derive(Clone, Deserialize)]
struct Thread {
    id: String,
    title: Option<String>,
}

#[derive(Clone, Deserialize)]
struct Threads {
    threads: Vec<Thread>,
}

#[derive(Deserialize)]
struct Accepted {
    ok: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurrentThread {
    thread_id: String,
}

static ACTIVATION_ERROR: GlobalSignal<Option<(Route, String)>> = Signal::global(|| None);

enum Action {
    Clone,
    Switch(String),
    Delete,
}

#[component]
pub(super) fn ThreadActions(
    project_id: String,
    session_id: String,
    thread_id: String,
    workspace_id: Option<String>,
    running: bool,
    revision: u64,
) -> Element {
    let navigator = use_navigator();
    let url = super::session_url(&session_id);
    let list_url = format!("{url}/threads");
    let threads = use_resource(use_reactive!(|(list_url, revision)| async move {
        let _ = revision;
        api::get::<Threads>(&list_url).await
    }));
    let mut busy = use_signal(|| false);
    let mut confirming = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let current = use_route::<Route>();
    use_effect(move || {
        let for_this_route = ACTIVATION_ERROR
            .peek()
            .as_ref()
            .is_some_and(|(route, _)| *route == current);
        if for_this_route && let Some((_, message)) = ACTIVATION_ERROR.write().take() {
            error.set(Some(message));
        }
    });
    let run = use_callback(move |action: Action| {
        if *busy.peek() || (running && !matches!(action, Action::Delete)) {
            return;
        }
        busy.set(true);
        confirming.set(false);
        error.set(None);
        let project_id = project_id.clone();
        let session_id = session_id.clone();
        let source_thread = thread_id.clone();
        let workspace_id = workspace_id.clone();
        let url = url.clone();
        let mut threads = threads;
        spawn(async move {
            match perform(action, &url, &source_thread).await {
                Ok((thread, activation_error)) => {
                    let route = session_route(project_id, session_id, thread.id, workspace_id);
                    if let Some(failure) = activation_error {
                        *ACTIVATION_ERROR.write() = Some((route.clone(), failure.to_string()));
                    }
                    navigator.replace(route);
                    threads.restart();
                }
                Err(failure) => error.set(Some(failure.to_string())),
            }
            busy.set(false);
        });
    });

    rsx! {
        div { class: "session-thread-actions",
            select {
                "aria-label": "Switch thread",
                disabled: busy() || running,
                value: "",
                onchange: move |event| {
                    let id = event.value();
                    if !id.is_empty() {
                        run.call(Action::Switch(id));
                    }
                },
                option { value: "", "Switch thread…" }
                if let Some(Ok(list)) = threads.read().as_ref() {
                    for thread in list.threads.iter() {
                        option { value: thread.id.clone(), "{thread.title.as_deref().filter(|title| !title.trim().is_empty()).unwrap_or(&thread.id)}" }
                    }
                }
            }
            button {
                r#type: "button",
                "data-testid": "session-clone-thread",
                disabled: busy() || running,
                onclick: move |_| run.call(Action::Clone),
                "Clone thread"
            }
            button {
                r#type: "button",
                "data-testid": "session-delete-thread",
                disabled: busy(),
                onclick: move |_| confirming.set(true),
                "Delete thread"
            }
            if confirming() {
                button {
                    r#type: "button",
                    "data-testid": "session-delete-confirm",
                    disabled: busy(),
                    onclick: move |_| run.call(Action::Delete),
                    if busy() { "Deleting…" } else { "Confirm delete" }
                }
                button {
                    r#type: "button",
                    disabled: busy(),
                    onclick: move |_| confirming.set(false),
                    "Cancel"
                }
            }
        }
        if let Some(message) = error() {
            ErrorNotice { message }
        }
    }
}

async fn perform(
    action: Action,
    url: &str,
    source_thread: &str,
) -> Result<(Thread, Option<ApiError>), ApiError> {
    match action {
        Action::Clone => {
            let thread = api::post::<Thread>(
                &format!("{url}/threads/clone"),
                &json!({"sourceThreadId": source_thread}),
            )
            .await?;
            activate(url, thread, None)
                .await
                .map(|thread| (thread, None))
        }
        Action::Switch(id) => activate(url, Thread { id, title: None }, None)
            .await
            .map(|thread| (thread, None)),
        Action::Delete => {
            let listed = api::get::<Threads>(&format!("{url}/threads")).await?;
            let replacement = listed
                .threads
                .into_iter()
                .find(|thread| thread.id != source_thread);
            let delete_url = format!("{url}/threads/{}", api::encode(source_thread));
            api::thread_request::<Accepted>(
                gloo_net::http::Request::delete(&delete_url),
                source_thread,
                None,
            )
            .await?;
            let result = match replacement.as_ref() {
                Some(next) => activate(url, next.clone(), Some("")).await,
                None => {
                    api::thread_request::<Thread>(
                        gloo_net::http::Request::post(&format!("{url}/threads")),
                        "",
                        Some(&json!({})),
                    )
                    .await
                }
            };
            match result {
                Ok(thread) => Ok((thread, None)),
                Err(ApiError::Http { status: 409, .. }) => {
                    let current = api::get::<CurrentThread>(url).await?;
                    Ok((
                        Thread {
                            id: current.thread_id,
                            title: None,
                        },
                        None,
                    ))
                }
                Err(error) => match replacement {
                    Some(next) => Ok((next, Some(error))),
                    None => Err(error),
                },
            }
        }
    }
}

async fn activate(url: &str, thread: Thread, expected: Option<&str>) -> Result<Thread, ApiError> {
    let url = format!("{url}/thread");
    let body = json!({"threadId": thread.id});
    let response: Accepted = match expected {
        Some(expected) => {
            api::thread_request(gloo_net::http::Request::post(&url), expected, Some(&body)).await?
        }
        None => api::post(&url, &body).await?,
    };
    if response.ok {
        Ok(thread)
    } else {
        Err(ApiError::Http {
            status: 200,
            message: Some("The thread could not be selected.".into()),
        })
    }
}

fn session_route(
    project_id: String,
    session_id: String,
    thread_id: String,
    workspace_id: Option<String>,
) -> Route {
    match workspace_id {
        Some(workspace_id) => Route::WorkspaceSession {
            project_id,
            sessionId: (workspace_id != session_id).then_some(session_id),
            workspace_id,
            thread_id,
        },
        None if thread_id == session_id => Route::UserSession {
            project_id,
            thread_id,
        },
        None => Route::WorkspaceSession {
            project_id,
            workspace_id: session_id,
            thread_id,
            sessionId: None,
        },
    }
}
