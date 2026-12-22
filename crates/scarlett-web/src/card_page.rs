use dioxus::prelude::*;

use crate::card_metadata::{CardMetadataEditor, Item};

#[component]
pub(super) fn CardPage(project_id: String, work_item_id: String) -> Element {
    let navigator = use_navigator();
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
                key: "{project_id}/{work_item_id}",
                project_id: project_id.clone(),
                work_item_id: work_item_id.clone(),
                refresh: card_refresh(),
                on_saved: move |_new_revision| {
                    card_refresh.set(card_refresh() + 1);
                },
                on_item: move |item| header.set(Some(item)),
                on_deleted: move |_| { navigator.replace("/"); },
            }
        }
    }
}
