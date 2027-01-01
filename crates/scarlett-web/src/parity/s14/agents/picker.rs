use dioxus::prelude::*;

use super::{
    client::{PROMPTS, read_choices},
    widgets::{Dialog, Problem, Search, use_listing},
};
use crate::ui::Button;

const PAGE: usize = 50;

#[component]
pub(super) fn PromptPicker(on_pick: EventHandler<String>, on_close: EventHandler<()>) -> Element {
    let mut page = use_signal(|| 0_usize);
    let search = use_signal(String::new);
    let mut listing = use_listing(move || {
        Some(format!(
            "{PROMPTS}?status=draft&page={}&perPage={PAGE}",
            page()
        ))
    });
    let loaded = listing.read();
    let body = match &*loaded {
        None => rsx! { p { class: "muted", role: "status", "Loading prompt blocks..." } },
        Some(Err(failure)) => {
            rsx! { Problem { failure: failure.clone(), what: "prompt blocks", retry: move |()| listing.restart() } }
        }
        Some(Ok(raw)) => {
            let blocks = read_choices(raw, "promptBlocks");
            let empty = blocks.is_empty() && page() == 0;
            let needle = search.read().to_lowercase();
            let shown: Vec<_> = blocks
                .into_iter()
                .filter(|block| {
                    block.name.to_lowercase().contains(&needle)
                        || block.description.to_lowercase().contains(&needle)
                })
                .collect();
            let more = raw["hasMore"].as_bool() == Some(true);
            rsx! {
                if empty {
                    p { class: "muted", "No prompt blocks available" }
                } else if shown.is_empty() {
                    p { class: "muted", role: "status", "No matching prompt blocks" }
                }
                ul { class: "cms-options",
                    for block in shown {
                        li { key: "{block.id}",
                            button { r#type: "button",
                                onclick: { let id = block.id.clone(); move |_| on_pick.call(id.clone()) },
                                strong { "{block.name}" }
                                span { class: "muted", "{block.description}" }
                            }
                        }
                    }
                }
                if more || page() > 0 {
                    nav { class: "actions", aria_label: "Prompt block pages",
                        Button { disabled: page() == 0, onclick: move |_| page -= 1, "Previous" }
                        span { "Page {page() + 1}" }
                        Button { disabled: !more, onclick: move |_| page += 1, "Next" }
                    }
                }
            }
        }
    };
    rsx! {
        Dialog { title: "Shared prompt", description: "Choose a prompt block to reference.", on_close,
            Search { label: "Search prompt blocks", value: search }
            {body}
        }
    }
}
