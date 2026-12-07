//! Draft session creation: `new` mints a draft id and opens `user/new/:draft`, which creates the
//! agent-controller session and then opens its thread. UNPROVEN against the native server.
use dioxus::prelude::*;

use crate::{ErrorNotice, FactoryShell, Redirect, Route, api};

/// Mints a draft session id, stable for the lifetime of the component that calls it.
fn draft_id() -> String {
    format!(
        "draft-{:016x}{:016x}",
        js_sys::Math::random().to_bits(),
        js_sys::Math::random().to_bits()
    )
}

/// `/factories/:id/new`: picks a draft id and continues at the draft route.
#[component]
pub(crate) fn NewSession(project_id: String) -> Element {
    let draft_session_id = use_hook(draft_id);
    rsx! { Redirect { to: Route::UserNewSession { project_id, draft_session_id } } }
}

/// Creates the draft session, then opens its thread. Shows the failure if the server refuses.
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

/// `/factories/:id/user/new/:draft`.
#[component]
pub(crate) fn UserNewSession(project_id: String, draft_session_id: String) -> Element {
    let child = rsx! { DraftSession { project_id: project_id.clone(), draft_session_id, work_item_id: None } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

/// `/factories/:id/cards/:work_item/new/:draft`: the draft session for a card. The original's
/// card-bound kickoff (repository branch session plus work-item start) has no native route yet,
/// so this creates the same plain draft session as the user route and keeps the card for the
/// failure link.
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
