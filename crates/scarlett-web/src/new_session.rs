use std::fmt::{self, Display};

use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::Deserialize;

use crate::{
    api, routes::Route, settings, shell::ErrorNotice, shell::FactoryShell, shell::Redirect,
};

#[derive(Deserialize)]
struct WorkItemsResponse {
    #[serde(rename = "workItems")]
    work_items: Vec<WorkItemIdentity>,
}

#[derive(Deserialize)]
struct WorkItemIdentity {
    id: String,
    #[serde(rename = "workItemId")]
    work_item_id: Option<String>,
}

impl WorkItemsResponse {
    fn work_item_id_for_card(&self, card_id: &str) -> Option<String> {
        self.work_items
            .iter()
            .find(|item| item.id == card_id)
            .and_then(|item| item.work_item_id.clone())
    }
}

#[derive(Debug)]
enum StartError {
    Account(String),
    Api(api::ApiError),
}

impl Display for StartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(message) => formatter.write_str(message),
            Self::Api(error) => Display::fmt(error, formatter),
        }
    }
}

impl StartError {
    fn requires_repository_link(&self) -> bool {
        matches!(
            self,
            Self::Api(api::ApiError::Http {
                status: 404,
                message: Some(message),
            }) if message == "Factory project has no source-control repository"
        )
    }
}

async fn resolve_work_item_id(project_id: &str, card_id: &str) -> Result<String, StartError> {
    let path = format!("{}/{}/work-items", api::PROJECTS, api::encode(project_id));
    let response = Request::get(&path)
        .query([("workItemId", card_id)])
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|error| StartError::Api(api::ApiError::from(error)))?;
    let response: WorkItemsResponse = api::decode(response).await.map_err(StartError::Api)?;
    response.work_item_id_for_card(card_id).ok_or_else(|| {
        StartError::Api(api::ApiError::Http {
            status: 404,
            message: Some("Work item not found".to_owned()),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{StartError, WorkItemsResponse};
    use crate::api;

    #[test]
    fn card_identity_resolves_to_the_underlying_work_item_id() {
        let response: WorkItemsResponse = serde_json::from_value(serde_json::json!({
            "workItems": [{"id": "board-card", "workItemId": "work-item"}]
        }))
        .expect("valid card projection");
        assert_eq!(
            response.work_item_id_for_card("board-card").as_deref(),
            Some("work-item")
        );
        assert_eq!(response.work_item_id_for_card("other-card"), None);
    }

    #[test]
    fn only_the_missing_repository_404_is_given_repository_guidance() {
        let missing_repository = StartError::Api(api::ApiError::Http {
            status: 404,
            message: Some("Factory project has no source-control repository".to_owned()),
        });
        let missing_session = StartError::Api(api::ApiError::Http {
            status: 404,
            message: Some("Session not found".to_owned()),
        });

        assert!(missing_repository.requires_repository_link());
        assert!(!missing_session.requires_repository_link());
    }
}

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
    let mut created = use_resource(use_reactive!(|(
        request_project,
        draft_session_id,
        request_card,
    )| async move {
        api::project_header(&request_project).map_err(StartError::Api)?;
        let resource = settings::draft_resource_id()
            .await
            .map_err(StartError::Account)?;
        let request_item = match request_card {
            Some(card_id) => Some(resolve_work_item_id(&request_project, &card_id).await?),
            None => None,
        };
        api::create_session(
            &request_project,
            &draft_session_id,
            &draft_session_id,
            resource.as_deref(),
            Some(&request_project),
            request_item.as_deref(),
        )
        .await
        .map_err(StartError::Api)
    }));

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
            if err.requires_repository_link() {
                p {
                    "Link a source-control repository before starting a Factory session; a working directory alone is not enough. "
                    Link {
                        to: Route::Settings { project_id: project_id.clone(), section: "repositories".to_owned() },
                        "Open repository settings"
                    }
                }
            }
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
    let child = rsx! { main { class: "session-page",
        DraftSession { project_id: project_id.clone(), draft_session_id, work_item_id: None }
    } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn CardNewSession(
    project_id: String,
    work_item_id: String,
    draft_session_id: String,
) -> Element {
    let child = rsx! {
        main { class: "session-page",
            DraftSession { project_id: project_id.clone(), draft_session_id, work_item_id: Some(work_item_id) }
        }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn WorkspaceNewSession(
    project_id: String,
    workspace_id: String,
    draft_session_id: String,
) -> Element {
    let request_project = project_id.clone();
    let mut created = use_resource(use_reactive!(
        |(request_project, workspace_id, draft_session_id)| async move {
            api::create_session(&request_project, &workspace_id, &draft_session_id, None, None, None).await
        }
    ));

    let child = match (&*created.read_unchecked(), created.state()()) {
        (None, _) | (_, UseResourceState::Pending) => {
            rsx! { p { role: "status", "Starting session…" } }
        }
        (Some(Ok(session)), _) => rsx! {
            Redirect { to: Route::WorkspaceSession { project_id: project_id.clone(), workspace_id: session.session_id.clone(), thread_id: session.thread_id.clone(), sessionId: None } }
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
    let child = rsx! { main { class: "session-page", {child} } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}
