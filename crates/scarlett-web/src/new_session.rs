use dioxus::prelude::*;

use crate::{ErrorNotice, FactoryShell, Redirect, Route, api, settings};

fn draft_id() -> String {
    format!(
        "draft-{:016x}{:016x}",
        js_sys::Math::random().to_bits(),
        js_sys::Math::random().to_bits()
    )
}

#[component]
pub(crate) fn NewSession(project_id: String) -> Element {
    let draft_session_id = use_hook(draft_id);
    rsx! { Redirect { to: Route::UserNewSession { project_id, draft_session_id } } }
}

#[component]
fn DraftSession(
    project_id: String,
    draft_session_id: String,
    work_item_id: Option<String>,
) -> Element {
    let request_project = project_id.clone();
    let request_card = work_item_id.clone();
    let mut created = use_resource(use_reactive!(
        |(request_project, draft_session_id, request_card)| async move {
            let resource = settings::draft_resource_id().await?;
            api::create_session(
                &draft_session_id,
                &draft_session_id,
                resource.as_deref(),
                Some(&request_project),
                request_card.as_deref(),
            )
            .await
            .map_err(|error| error.to_string())
        }
    ));

    if created.state()() == UseResourceState::Pending {
        return rsx! { p { role: "status", "Starting session…" } };
    }
    match &*created.read_unchecked() {
        None => rsx! { p { role: "status", "Starting session…" } },
        Some(Ok(session)) => rsx! {
            Redirect { to: Route::UserSession { project_id, thread_id: session.thread_id.clone() } }
        },
        Some(Err(err)) => rsx! {
            ErrorNotice { message: err.to_string() }
            button {
                r#type: "button",
                "data-testid": "retry-session-start",
                onclick: move |_| {
                    if created.state()() != UseResourceState::Pending {
                        created.restart();
                    }
                },
                "Retry starting session"
            }
            if let Some(work_item_id) = work_item_id {
                Link { to: Route::Card { project_id: project_id.clone(), work_item_id }, "Back to card" }
            }
        },
    }
}

#[component]
pub(crate) fn UserNewSession(project_id: String, draft_session_id: String) -> Element {
    let child = rsx! { DraftSession { project_id: project_id.clone(), draft_session_id, work_item_id: None } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn CardNewSession(
    project_id: String,
    work_item_id: String,
    draft_session_id: String,
) -> Element {
    let child = rsx! {
        DraftSession { project_id: project_id.clone(), draft_session_id, work_item_id: Some(work_item_id) }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn WorkspaceNewSession(
    project_id: String,
    workspace_id: String,
    draft_session_id: String,
) -> Element {
    let mut created = use_resource(use_reactive!(
        |(workspace_id, draft_session_id)| async move {
            api::create_session(&workspace_id, &draft_session_id, None, None, None).await
        }
    ));

    let child = match (&*created.read_unchecked(), created.state()()) {
        (None, _) | (_, UseResourceState::Pending) => {
            rsx! { p { role: "status", "Starting session…" } }
        }
        (Some(Ok(session)), _) => rsx! {
            Redirect { to: Route::WorkspaceSession { project_id: project_id.clone(), workspace_id: session.session_id.clone(), thread_id: session.thread_id.clone() } }
        },
        (Some(Err(err)), _) => rsx! {
            ErrorNotice { message: err.to_string() }
            button {
                r#type: "button",
                "data-testid": "retry-session-start",
                onclick: move |_| {
                    if created.state()() != UseResourceState::Pending {
                        created.restart();
                    }
                },
                "Retry starting session"
            }
        },
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}
