//! Card detail page for standalone card viewing.
//!
//! Renders the card's metadata editor outside the board context, for URLs like
//! `/factories/:project_id/cards/:work_item_id`. The editor owns loading, saving and the stage
//! history timeline; the header mirrors the server copy the editor last loaded or saved, so a
//! title save updates the heading.
//!
//! The draft variant (`/factories/:project_id/cards/:work_item_id/new/:draft_session_id`) is
//! rendered by `new_session::CardNewSession`, not this page.

use dioxus::prelude::*;

use crate::card_metadata::{CardMetadataEditor, Item};

/// Standalone card detail page.
#[component]
pub(super) fn CardPage(project_id: String, work_item_id: String) -> Element {
    let mut card_refresh = use_signal(|| 0_u64);
    let mut header = use_signal(|| None::<Item>);
    let heading = header
        .read()
        .as_ref()
        .map(|item| (item.title.clone(), item.id.clone()));

    rsx! {
        main { class: "card-page", "data-testid": "card-page",
            header { class: "card-page-header",
                Link { to: "/".to_string(), "← Back to projects" }
                if let Some((title, id)) = heading {
                    h1 { "{title}" }
                    p { class: "muted", "Card {id}" }
                }
            }
            CardMetadataEditor {
                project_id: project_id.clone(),
                work_item_id: work_item_id.clone(),
                refresh: card_refresh(),
                on_saved: move |_new_revision| {
                    card_refresh.set(card_refresh() + 1);
                },
                on_item: move |item| header.set(Some(item)),
            }
        }
    }
}
