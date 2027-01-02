use dioxus::prelude::*;
use serde::Deserialize;

use crate::{api, shell::ErrorNotice};

#[derive(Deserialize)]
struct Workspace {
    available: bool,
}

#[derive(Deserialize)]
struct Started {
    started: bool,
}

#[component]
pub(super) fn WakeWorkspace(session_id: String, on_started: EventHandler<()>) -> Element {
    let status_url = format!(
        "/web/workspace/changes/patches?scope=uncommitted&workspacePath={}",
        api::encode(&session_id)
    );
    let session_url = format!("/web/user-sessions/{}", api::encode(&session_id));
    let start_url = format!("{session_url}/sandbox/start");
    let mut workspace = use_resource(move || {
        let status_url = status_url.clone();
        let session_url = session_url.clone();
        async move {
            let workspace = api::get::<Workspace>(&status_url).await?;
            if !workspace.available {
                api::get::<serde::de::IgnoredAny>(&session_url).await?;
            }
            Ok::<_, api::ApiError>(workspace)
        }
    });
    let mut starting = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    if !matches!(&*workspace.read(), Some(Ok(state)) if !state.available) {
        return rsx! {};
    }
    rsx! {
        section { class: "session-page-nav", "data-workspace": "stopped",
            span { class: "muted", "The workspace isn't running." }
            button {
                r#type: "button",
                disabled: starting(),
                onclick: move |_| {
                    if *starting.peek() {
                        return;
                    }
                    starting.set(true);
                    error.set(None);
                    let url = start_url.clone();
                    spawn(async move {
                        match api::post_bare::<Started>(&url).await {
                            Ok(response) if response.started => {
                                workspace.restart();
                                on_started.call(());
                            }
                            Ok(_) => error.set(Some("The workspace did not start.".into())),
                            Err(failure) => error.set(Some(failure.to_string())),
                        }
                        starting.set(false);
                    });
                },
                if starting() { "Starting…" } else { "Start workspace" }
            }
            if let Some(message) = error() {
                ErrorNotice { message }
            }
        }
    }
}
