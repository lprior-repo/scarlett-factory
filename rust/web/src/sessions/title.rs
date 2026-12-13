use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{ErrorNotice, api};

#[derive(Deserialize)]
struct Details {
    session: Session,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    user_id: String,
    title: Option<String>,
}

#[derive(Deserialize)]
struct Saved {
    title: String,
}

#[component]
pub(super) fn SessionTitle(id: String) -> Element {
    let mut revision = use_context::<crate::feed::ProjectFeed>().revision;
    let path = format!("/web/user-sessions/{}", api::encode(&id));
    let mut detail = use_resource({
        let path = path.clone();
        move || {
            let path = path.clone();
            async move { api::get::<Details>(&path).await }
        }
    });
    let mut draft = use_signal(|| None::<String>);
    let mut saved = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let state = detail.read();
    let session = match state.as_ref() {
        Some(Ok(details)) => &details.session,
        Some(Err(api::ApiError::Http { status: 404, .. })) => {
            return rsx! { h1 { "Session transcript" } };
        }
        Some(Err(failure)) => {
            return rsx! {
                h1 { "Session transcript" }
                ErrorNotice { message: format!("Could not load the session title. {failure}") }
                button { onclick: move |_| detail.restart(), "Retry title" }
            };
        }
        None => {
            return rsx! { h1 { "Session transcript" } span { role: "status", "Loading title…" } };
        }
    };
    let title = saved()
        .or_else(|| session.title.clone())
        .unwrap_or_default();
    let heading = super::or_label(Some(&title), "Session transcript");
    let save = EventHandler::new(move |manual: Option<String>| {
        if *busy.peek() {
            return;
        }
        busy.set(true);
        error.set(None);
        let url = format!("{path}/title");
        spawn(async move {
            let result = match manual {
                Some(title) => api::put::<Saved>(&url, &json!({ "title": title })).await,
                None => api::post_bare::<Saved>(&url).await,
            };
            match result {
                Ok(response) => {
                    saved.set(Some(response.title));
                    revision += 1;
                    draft.set(None);
                }
                Err(failure) => error.set(Some(failure.to_string())),
            }
            busy.set(false);
        });
    });
    rsx! {
        div { class: "board-header",
            h1 { "{heading}" }
            if session.user_id == "local" {
                if let Some(value) = draft() {
                    form { class: "move-form",
                        onsubmit: move |event| {
                            event.prevent_default();
                            if let Some(value) = draft().filter(|value| !value.trim().is_empty()) {
                                save.call(Some(value));
                            }
                        },
                        label { "Session title"
                            input {
                                value: "{value}", required: true, disabled: busy(),
                                oninput: move |event| draft.set(Some(event.value())),
                            }
                        }
                        button { r#type: "submit", disabled: busy() || value.trim().is_empty(), "Save title" }
                        button { r#type: "button", disabled: busy(), onclick: move |_| {
                            draft.set(None);
                            error.set(None);
                        }, "Cancel" }
                    }
                } else {
                    button { disabled: busy(), onclick: move |_| {
                        error.set(None);
                        draft.set(Some(title.clone()));
                    }, "Rename session" }
                    button { disabled: busy(), onclick: move |_| save.call(None), "Generate title" }
                }
                if busy() { span { role: "status", "Updating title…" } }
            }
        }
        if let Some(message) = error() { ErrorNotice { message } }
    }
}
