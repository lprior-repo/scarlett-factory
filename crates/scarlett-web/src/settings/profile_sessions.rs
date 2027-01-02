use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::Deserialize;

use crate::api::{self, encode};

#[derive(Clone, Deserialize, PartialEq)]
struct SessionList {
    sessions: Vec<Session>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Session {
    id: String,
    label: String,
    login: String,
    provider: String,
    current: bool,
    revocable: bool,
}

#[component]
pub(super) fn Sessions() -> Element {
    let mut revision = use_signal(|| 0_u64);
    let mut error = use_signal(|| None::<String>);
    let mut pending = use_signal(|| None::<String>);
    let version = revision();
    let mut sessions = use_resource(use_reactive!(|(version)| async move {
        let _ = version;
        api::get::<SessionList>("/api/v1/auth/sessions").await
    }));
    rsx! {
        section { class: "settings-group", aria_label: "Account sessions",
            h1 { "Sessions" }
            if let Some(message) = error() { p { role: "alert", "{message}" } }
            match &*sessions.read() {
                None => rsx! { p { role: "status", "Loading sessions..." } },
                Some(Err(api::ApiError::Http { status: 401, .. })) => rsx! {
                    p { role: "alert", "Sign in to view your sessions." }
                },
                Some(Err(api::ApiError::Http { status: 403, .. })) => rsx! {
                    p { role: "alert", "You don't have permission to view sessions." }
                },
                Some(Err(failure)) => rsx! {
                    p { role: "alert", "Could not load sessions: {failure}" }
                    button { r#type: "button", onclick: move |_| sessions.restart(), "Retry sessions" }
                },
                Some(Ok(list)) if list.sessions.is_empty() => rsx! { p { "No active sessions." } },
                Some(Ok(list)) => rsx! {
                    ul {
                        for session in &list.sessions {
                            li { key: "{session.id}",
                                strong { "{session.label}" }
                                span { " {session.login} ({session.provider})" }
                                if session.current { span { " Current session" } }
                                if session.revocable {
                                    button {
                                        r#type: "button",
                                        disabled: pending().is_some(),
                                        onclick: {
                                            let id = session.id.clone();
                                            move |_| {
                                                let id = id.clone();
                                                pending.set(Some(id.clone()));
                                                error.set(None);
                                                spawn(async move {
                                                    let result = Request::delete(&format!("/api/v1/auth/sessions/{}", encode(&id))).send().await;
                                                    match result {
                                                        Ok(response) if response.ok() => revision += 1,
                                                        Ok(response) => error.set(Some(format!("Could not revoke session (HTTP {}).", response.status()))),
                                                        Err(failure) => error.set(Some(format!("Could not revoke session: {failure}"))),
                                                    }
                                                    pending.set(None);
                                                });
                                            }
                                        },
                                        "Revoke"
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}
