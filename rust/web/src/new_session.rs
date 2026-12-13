use dioxus::prelude::*;

use crate::{ErrorNotice, FactoryShell, Redirect, Route, api};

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
    let created = use_resource({
        let project_id = project_id.clone();
        let draft_session_id = draft_session_id.clone();
        move || {
            let project_id = project_id.clone();
            let draft_session_id = draft_session_id.clone();
            async move { api::create_session(&draft_session_id, &project_id).await }
        }
    });

    match &*created.read_unchecked() {
        None => rsx! { p { role: "status", "Starting session…" } },
        Some(Ok(_)) => rsx! {
            Redirect { to: Route::UserSession { project_id, thread_id: draft_session_id } }
        },
        Some(Err(err)) => rsx! {
            ErrorNotice { message: err.to_string() }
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
    let created = use_resource({
        let workspace_id = workspace_id.clone();
        let draft_session_id = draft_session_id.clone();
        move || {
            let workspace_id = workspace_id.clone();
            let draft_session_id = draft_session_id.clone();
            async move { api::create_session(&draft_session_id, &workspace_id).await }
        }
    });

    let child = match &*created.read_unchecked() {
        None => rsx! { p { role: "status", "Starting session…" } },
        Some(Ok(_)) => rsx! {
            Redirect { to: Route::WorkspaceSession { project_id: project_id.clone(), workspace_id: workspace_id.clone(), thread_id: draft_session_id } }
        },
        Some(Err(err)) => rsx! { ErrorNotice { message: err.to_string() } },
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}
