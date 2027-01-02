use dioxus::prelude::*;
use serde::Deserialize;

use super::client::Thread;
use crate::{api, routes::Route, shell::ErrorNotice};

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ThreadPage {
    threads: Vec<Thread>,
    has_more: bool,
}

async fn load(project: &str, page: u32) -> Result<ThreadPage, api::ApiError> {
    let url = format!("/api/memory/threads?resourceId={}&perPage=25&page={page}", api::encode(project));
    api::get_project(&url, project).await
}

#[component]
pub(in crate::pages) fn Index(project_id: String) -> Element {
    let mut page = use_signal(|| 0_u32);
    let project = project_id.clone();
    let mut threads = use_resource(move || {
        let project = project.clone();
        let page = page();
        async move { load(&project, page).await }
    });
    let pending = threads.state()() == UseResourceState::Pending;
    let state = threads.read();
    rsx! {
        section { class: "chats", aria_label: "Chats", aria_busy: pending,
            h1 { "Chats" }
            Link { to: Route::ChatsNew { project_id: project_id.clone() }, "New chat" }
            match &*state {
                _ if pending => rsx! { p { role: "status", "Loading chats…" } },
                None => rsx! { p { role: "status", "Loading chats…" } },
                Some(Err(error)) => rsx! {
                    ErrorNotice { message: error.to_string() }
                    button { r#type: "button", onclick: move |_| threads.restart(), "Try again" }
                },
                Some(Ok(result)) => rsx! {
                    if result.threads.is_empty() { p { "No chats yet." } }
                    ul { for thread in &result.threads {
                        li { key: "{thread.id}",
                            Link {
                                to: Route::ChatsDetail { project_id: project_id.clone(), chat_id: thread.id.clone() },
                                {thread.title()}
                            }
                            if let Some(agent) = thread.agent_id() { span { class: "muted", " · {agent}" } }
                        }
                    } }
                    if page() > 0 || result.has_more {
                        nav { aria_label: "Chat pages",
                            button { r#type: "button", disabled: page() == 0, onclick: move |_| page.set(page().saturating_sub(1)), "Previous" }
                            button { r#type: "button", disabled: !result.has_more, onclick: move |_| page.set(page().saturating_add(1)), "Next" }
                        }
                    }
                },
            }
        }
    }
}
