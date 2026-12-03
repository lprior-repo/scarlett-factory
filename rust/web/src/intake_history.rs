//! Intake history and links to test items that were not routed.

use dioxus::prelude::*;
use serde::Deserialize;

use crate::{ErrorNotice, api, dates};

pub(super) const NOT_ROUTED_ANCHOR: &str = "not-routed";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Decision {
    id: String,
    title: String,
    url: Option<String>,
    reason: Option<String>,
    source_key: Option<String>,
    board_key: Option<String>,
    decided_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NotRouted {
    not_routed: Vec<Decision>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkippedGroup {
    route_id: String,
    count: u64,
    latest: Decision,
}

#[derive(Deserialize)]
struct Skipped {
    skipped: Vec<SkippedGroup>,
}

#[component]
pub(super) fn IntakeHistory(
    project_id: String,
    show_not_routed: bool,
    on_test: EventHandler<String>,
) -> Element {
    rsx! {
        section { class: "intake-history", aria_label: "Intake history",
            NotRoutedList { project_id: project_id.clone(), expanded: show_not_routed, on_test }
            SkippedList { project_id }
        }
    }
}

#[component]
fn NotRoutedList(project_id: String, expanded: bool, on_test: EventHandler<String>) -> Element {
    let path = format!("{}/intake/not-routed", api::project_path(&project_id));
    let first = use_resource({
        let path = path.clone();
        move || {
            let path = path.clone();
            async move { api::get::<NotRouted>(&path).await }
        }
    });
    let mut pages = use_signal(Vec::<NotRouted>::new);
    let mut busy = use_signal(|| false);
    let mut load_error = use_signal(|| None::<String>);
    let first = first.read();
    let more = pages.read();
    rsx! {
        details { id: NOT_ROUTED_ANCHOR, open: expanded,
            summary { "Not routed" }
            p { class: "muted", "Issues and pull requests that no board’s intake rules took, oldest first." }
            match first.as_ref() {
                None => rsx! { p { role: "status", "Loading items not routed…" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
                Some(Ok(initial)) => {
                    let next = more.last().unwrap_or(initial).next_cursor.as_deref();
                    rsx! {
                        if initial.not_routed.is_empty() {
                            p { "No items are waiting to be routed." }
                        } else {
                            ul { class: "intake-history-list", aria_label: "Items not routed",
                                for item in std::iter::once(initial).chain(more.iter()).flat_map(|page| &page.not_routed) {
                                    li { key: "{item.id}",
                                        {decision(item, false)}
                                        button { r#type: "button",
                                            onclick: {
                                                let id = item.id.clone();
                                                move |_| on_test.call(id.clone())
                                            },
                                            "Why?"
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(message) = load_error() {
                            ErrorNotice { message }
                        }
                        if let Some(cursor) = next {
                            button {
                                r#type: "button",
                                aria_disabled: busy(),
                                onclick: {
                                    let url = format!("{path}?cursor={}", api::encode(cursor));
                                    move |_| {
                                        if *busy.peek() {
                                            return;
                                        }
                                        busy.set(true);
                                        load_error.set(None);
                                        let url = url.clone();
                                        spawn(async move {
                                            match api::get::<NotRouted>(&url).await {
                                                Ok(page) => pages.write().push(page),
                                                Err(error) => load_error.set(Some(error.to_string())),
                                            }
                                            busy.set(false);
                                        });
                                    }
                                },
                                if busy() { "Loading more…" } else { "Load more" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn SkippedList(project_id: String) -> Element {
    let path = format!("{}/intake/skipped", api::project_path(&project_id));
    let groups = use_resource(move || {
        let path = path.clone();
        async move { api::get::<Skipped>(&path).await }
    });
    let groups = groups.read();
    rsx! {
        details {
            summary { "Skipped rules" }
            p { class: "muted", "Card-move rules skipped in the last 30 days and the most recent item for each rule." }
            match groups.as_ref() {
                None => rsx! { p { role: "status", "Loading skipped rules…" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
                Some(Ok(groups)) if groups.skipped.is_empty() => rsx! { p { "No skipped rules in the last 30 days." } },
                Some(Ok(groups)) => rsx! {
                    ul { class: "intake-history-list", aria_label: "Skipped rules",
                        for group in &groups.skipped {
                            li { key: "{group.route_id}",
                                h2 { "Rule {group.route_id}" }
                                p { class: "muted", "{group.count} skipped" }
                                {decision(&group.latest, true)}
                            }
                        }
                    }
                },
            }
        }
    }
}

fn decision(item: &Decision, skipped: bool) -> Element {
    let url = item.url.as_deref().filter(|url| {
        url.split_once("://").is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
        })
    });
    let reason = item.reason.as_deref().unwrap_or(if skipped {
        "Rule did not move the card."
    } else {
        "No board’s rules match it."
    });
    let time = dates::decision_time(&item.decided_at);
    rsx! {
        p {
            if let Some(url) = url {
                a { href: "{url}", target: "_blank", rel: "noreferrer", "{item.title}" }
            } else {
                strong { "{item.title}" }
            }
        }
        p { "{reason}" }
        p { class: "muted intake-history-meta",
            if let Some(source) = &item.source_key {
                span { "Source: {source}" }
            }
            if skipped && let Some(board) = &item.board_key {
                span { "Board: {board}" }
            }
            time { datetime: "{item.decided_at}", "{time}" }
        }
    }
}
