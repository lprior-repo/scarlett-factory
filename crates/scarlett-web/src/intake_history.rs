use std::collections::HashSet;

use dioxus::dioxus_core::Task;
use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::Deserialize;

use crate::{api, dates, shell::ErrorNotice, shell::FactoryShellData};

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
    can_edit: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RouteAgain {
    board_key: String,
}

enum FilingNotice {
    Queued { title: String, board: String },
    Failed(String),
}

async fn history_page(path: &str, cursor: Option<&str>) -> Result<NotRouted, api::ApiError> {
    match cursor {
        None => api::get(path).await,
        Some(cursor) => api::get(&format!("{path}?cursor={}", api::encode(cursor))).await,
    }
}

async fn refill(path: &str, depth: usize) -> Result<Vec<NotRouted>, api::ApiError> {
    let mut loaded = Vec::new();
    loaded.push(history_page(path, None).await?);
    for _ in 1..depth {
        let Some(cursor) = loaded.last().and_then(|page| page.next_cursor.as_deref()) else {
            break;
        };
        loaded.push(history_page(path, Some(cursor)).await?);
    }
    Ok(loaded)
}

async fn route_again(path: &str, item: &str) -> Result<RouteAgain, api::ApiError> {
    let url = format!("{path}/{}/route-again", api::encode(item));
    api::decode(
        Request::post(&url)
            .header("accept", "application/json")
            .send()
            .await?,
    )
    .await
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
    let mut refresh_depth = use_signal(|| 1);
    let mut history = use_resource({
        let path = path.clone();
        move || {
            let path = path.clone();
            let depth = *refresh_depth.peek();
            async move { refill(&path, depth).await }
        }
    });
    let mut pages = use_signal(Vec::<NotRouted>::new);
    let mut paging = use_signal(|| None::<Task>);
    let mut load_error = use_signal(|| None::<String>);
    let mut pending = use_signal(HashSet::<String>::new);
    let mut queued = use_signal(HashSet::<String>::new);
    let mut notice = use_signal(|| None::<FilingNotice>);
    let shell = use_context::<FactoryShellData>();
    let submit = {
        let path = path.clone();
        EventHandler::new(move |(id, title): (String, String)| {
            if queued.peek().contains(&id) || !pending.write().insert(id.clone()) {
                return;
            }
            notice.set(None);
            let path = path.clone();
            spawn(async move {
                let result = route_again(&path, &id).await;
                pending.write().remove(&id);
                match result {
                    Ok(placement) => {
                        queued.write().insert(id);
                        notice.set(Some(FilingNotice::Queued {
                            title,
                            board: placement.board_key,
                        }));
                    }
                    Err(error) => {
                        notice.set(Some(FilingNotice::Failed(error.to_string())));
                        if history.finished() {
                            let depth = history
                                .peek()
                                .as_ref()
                                .and_then(|result| result.as_ref().ok())
                                .map_or(1, Vec::len)
                                + pages.peek().len();
                            refresh_depth.set(depth);
                            if let Some(task) = paging.write().take() {
                                task.cancel();
                            }
                            pages.write().clear();
                            load_error.set(None);
                            history.restart();
                        }
                    }
                }
            });
        })
    };
    let first = history.read();
    let more = pages.read();
    let queued = queued.read();
    let pending = pending.read();
    rsx! {
        details { id: NOT_ROUTED_ANCHOR, open: expanded,
            summary { "Not routed" }
            p { class: "muted", "Issues and pull requests that no board’s intake rules took, oldest first." }
            match &*notice.read() {
                Some(FilingNotice::Queued { title, board }) => {
                    let shell = shell.read();
                    let name = shell.as_ref().and_then(|result| result.as_ref().ok())
                        .and_then(|(_, catalog)| catalog.boards.iter().find(|entry| entry.id == *board))
                        .map_or(board.as_str(), |entry| entry.name.as_deref().unwrap_or(&entry.title));
                    rsx! { p { class: "notice", role: "status", "Filing “{title}” on {name}." } }
                }
                Some(FilingNotice::Failed(message)) => rsx! { ErrorNotice { message: message.clone() } },
                None => rsx! {},
            }
            match first.as_ref() {
                None => rsx! { p { role: "status", "Loading items not routed…" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
                Some(Ok(initial)) => {
                    let next = more.last().or_else(|| initial.last()).and_then(|page| page.next_cursor.as_deref());
                    let can_edit = initial.first().is_some_and(|page| page.can_edit);
                    let mut visible = initial.iter().chain(more.iter()).flat_map(|page| &page.not_routed)
                        .filter(|item| !queued.contains(&item.id)).peekable();
                    rsx! {
                        if let Some(message) = not_routed_empty_message(visible.peek().is_some(), next.is_some()) {
                            p { role: "status", "{message}" }
                        } else {
                            ul { class: "intake-history-list", aria_label: "Items not routed",
                                for item in visible {
                                    li { key: "{item.id}",
                                        {decision(item, false)}
                                        button { r#type: "button",
                                            onclick: {
                                                let id = item.id.clone();
                                                move |_| on_test.call(id.clone())
                                            },
                                            "Why?"
                                        }
                                        if can_edit {
                                            button {
                                                r#type: "button",
                                                title: "Change a board’s rules, then route it again.",
                                                disabled: pending.contains(&item.id),
                                                onclick: {
                                                    let item = (item.id.clone(), item.title.clone());
                                                    move |_| submit.call(item.clone())
                                                },
                                                if pending.contains(&item.id) { "Routing…" } else { "Route again" }
                                            }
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
                                disabled: paging().is_some() || history.pending(),
                                onclick: {
                                    let path = path.clone();
                                    let cursor = cursor.to_owned();
                                    move |_| {
                                        if paging.peek().is_some() || history.pending() {
                                            return;
                                        }
                                        let path = path.clone();
                                        let cursor = cursor.clone();
                                        load_error.set(None);
                                        let task = spawn(async move {
                                            match history_page(&path, Some(&cursor)).await {
                                                Ok(page) => pages.write().push(page),
                                                Err(error) => load_error.set(Some(error.to_string())),
                                            }
                                            paging.set(None);
                                        });
                                        paging.set(Some(task));
                                    }
                                },
                                if paging().is_some() { "Loading more…" } else { "Load more" }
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

fn not_routed_empty_message(has_visible: bool, has_next: bool) -> Option<&'static str> {
    match (has_visible, has_next) {
        (true, _) => None,
        (false, true) => Some("No items on the loaded pages. Load more to check remaining items."),
        (false, false) => Some("No items are waiting to be routed."),
    }
}

fn decision(item: &Decision, skipped: bool) -> Element {
    let url = item.url.as_deref().filter(|url| {
        url.split_once("://").is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
        })
    });
    let reason = decision_reason(item.reason.as_deref(), skipped);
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

fn decision_reason(reason: Option<&str>, skipped: bool) -> &str {
    reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .unwrap_or(if skipped {
            "Rule did not move the card."
        } else {
            "No board’s rules match it."
        })
}

#[cfg(test)]
mod tests {
    use super::{decision_reason, not_routed_empty_message};

    #[test]
    fn empty_loaded_pages_distinguish_more_results() {
        assert_eq!(not_routed_empty_message(true, false), None);
        assert_eq!(not_routed_empty_message(true, true), None);
        assert_eq!(
            not_routed_empty_message(false, false),
            Some("No items are waiting to be routed.")
        );
        assert_eq!(
            not_routed_empty_message(false, true),
            Some("No items on the loaded pages. Load more to check remaining items.")
        );
    }

    #[test]
    fn blank_reasons_use_the_display_fallback() {
        assert_eq!(
            decision_reason(Some(" "), true),
            "Rule did not move the card."
        );
        assert_eq!(
            decision_reason(Some(""), false),
            "No board’s rules match it."
        );
        assert_eq!(decision_reason(None, false), "No board’s rules match it.");
        assert_eq!(
            decision_reason(Some("  Existing reason  "), false),
            "Existing reason"
        );
    }
}
