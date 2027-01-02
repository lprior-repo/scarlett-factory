use dioxus::prelude::*;

use super::{
    client::{PROMPTS, read_choices},
    widgets::{Dialog, Problem, Search, use_listing},
};
use crate::ui::Button;

const PAGE: usize = 50;

#[component]
pub(super) fn PromptPicker(on_pick: EventHandler<String>, on_close: EventHandler<()>) -> Element {
    let page = use_signal(|| 0_usize);
    let search = use_signal(String::new);
    let mut listing = use_listing(move || {
        Some(format!(
            "{PROMPTS}?status=draft&page={}&perPage={PAGE}",
            page()
        ))
    });
    let loaded = listing.read();
    match &*loaded {
        None => rsx! { p { class: "muted", role: "status", "Loading prompt blocks..." } },
        Some(Err(failure)) => {
            rsx! { Problem { failure: failure.clone(), what: "prompt blocks", retry: move |()| listing.restart() } }
        }
        Some(Ok(raw)) => rsx! {
            PromptPickerView { raw: raw.clone(), page, search, on_pick, on_close }
        },
    }
}

#[component]
pub(crate) fn PromptPickerView(
    raw: serde_json::Value,
    page: Signal<usize>,
    search: Signal<String>,
    on_pick: EventHandler<String>,
    on_close: EventHandler<()>,
) -> Element {
    let blocks = read_choices(&raw, "promptBlocks");
    let needle = search.read().to_lowercase();
    let searching = !needle.is_empty();
    let shown: Vec<_> = blocks
        .into_iter()
        .filter(|block| {
            block.name.to_lowercase().contains(&needle)
                || block.description.to_lowercase().contains(&needle)
        })
        .collect();
    let more = raw.get("hasMore").and_then(|value| value.as_bool()) == Some(true);
    rsx! {
        Dialog { title: "Shared prompt", description: "Choose a prompt block to reference.", on_close,
            Search { label: "Search prompt blocks", value: search,
                on_change: move |_| page.set(0),
            }
            if shown.is_empty() {
                p { class: "muted", role: "status",
                    if searching || page() > 0 { "No matching prompt blocks" } else { "No prompt blocks available" }
                }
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
}
