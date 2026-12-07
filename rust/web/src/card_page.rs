//! Card detail page for standalone card viewing.
//!
//! Renders the card's metadata editor and stage history timeline outside the board context,
//! for URLs like `/factories/:project_id/cards/:work_item_id`. The draft session variant
//! (`/factories/:project_id/cards/:work_item_id/new/:draft_session_id`) also loads the card
//! for editing before the session starts.

use dioxus::prelude::*;
use gloo_net::http::{Request, Response};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, de::DeserializeOwned};

use crate::ErrorNotice;
use crate::api::ApiError;
use crate::card_metadata::{CardMetadataEditor, Item};
use crate::card_timeline::CardTimeline;

const PROJECTS: &str = "/web/factory/projects";
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

fn encode(value: &str) -> impl std::fmt::Display + '_ {
    utf8_percent_encode(value, URI_COMPONENT)
}

#[derive(Deserialize)]
struct ItemList {
    #[serde(rename = "workItems")]
    work_items: Vec<Item>,
}

#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
    error: Option<String>,
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, ApiError> {
    if response.ok() {
        return Ok(response.json().await?);
    }
    let status = response.status();
    let message = response
        .json::<Failure>()
        .await
        .ok()
        .and_then(|failure| failure.message.or(failure.error));
    Err(ApiError::Http { status, message })
}

async fn load_work_item(project_id: &str, work_item_id: &str) -> Result<Item, ApiError> {
    let path = format!("{PROJECTS}/{}/work-items", encode(project_id));
    let response = Request::get(&path)
        .query([("workItemId", work_item_id)])
        .header("accept", "application/json")
        .send()
        .await?;
    let list: ItemList = decode(response).await?;
    list.work_items
        .into_iter()
        .find(|item| item.id == work_item_id)
        .ok_or(ApiError::Http {
            status: 404,
            message: Some("Work item not found".to_string()),
        })
}

/// Standalone card detail page that loads its own card data.
#[component]
pub(super) fn CardPage(project_id: String, work_item_id: String) -> Element {
    let item = use_resource(use_reactive!(|project_id, work_item_id| async move {
        load_work_item(&project_id, &work_item_id).await
    }));

    match &*item.read() {
        None => rsx! { main { class: "card-page", p { role: "status", "Loading card…" } } },
        Some(Err(error)) => rsx! {
            main { class: "card-page",
                header { class: "card-page-header",
                    Link { to: "/".to_string(), "← Back to projects" }
                }
                ErrorNotice { message: error.to_string() }
            }
        },
        Some(Ok(card)) => {
            let mut card_refresh = use_signal(|| 0_u64);
            let latest = use_signal(|| Some(card.clone()));

            rsx! {
                main { class: "card-page", "data-testid": "card-page",
                    header { class: "card-page-header",
                        Link { to: "/".to_string(), "← Back to projects" }
                        h1 { "{card.title}" }
                        p { class: "muted", "Card {card.id}" }
                    }
                    CardMetadataEditor {
                        project_id: project_id.clone(),
                        work_item_id: work_item_id.clone(),
                        refresh: card_refresh(),
                        on_saved: move |_new_revision| {
                            card_refresh.set(card_refresh() + 1);
                        }
                    }
                    CardTimeline { latest }
                }
            }
        }
    }
}

/// Card page variant that loads the card for a draft session.
/// Same as CardPage; the draft session context is handled by the session UI.
#[component]
pub(super) fn CardDraftPage(
    project_id: String,
    work_item_id: String,
    draft_session_id: String,
) -> Element {
    rsx! {
        CardPage { project_id, work_item_id }
    }
}
