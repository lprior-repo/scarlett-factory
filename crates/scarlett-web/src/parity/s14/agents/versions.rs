use dioxus::prelude::*;

use super::{
    client::{self, Version},
    routes::Place,
    widgets::use_editor,
};
use crate::ui::Button;

#[component]
pub(super) fn VersionPanel(place: Place) -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    let mut busy = use_signal(|| false);
    let state = session.read();
    let agent = match &place.agent {
        Some(agent) => agent.clone(),
        None => String::new(),
    };
    let active_number = state
        .active
        .as_deref()
        .and_then(|active| state.versions.number(active));
    let current = place
        .version
        .clone()
        .or_else(|| state.versions.latest_id().map(str::to_owned));
    let latest = state.versions.latest_id().map(str::to_owned);
    rsx! {
        aside { class: "cms-versions", aria_labelledby: "version-history",
            h2 { id: "version-history", "Version history" }
            if state.versions.versions.is_empty() { p { class: "muted", "No versions yet" } }
            ol {
                for version in state.versions.versions.iter().cloned() {
                    VersionRow {
                        key: "{version.id}",
                        place: place.clone(),
                        version: version.clone(),
                        latest: latest.clone(),
                        current: current.clone(),
                        published: state.active.as_ref() == Some(&version.id),
                        active_number,
                    }
                }
            }
            if state.versions.has_more {
                OlderVersions { agent, busy }
            }
        }
    }
}

#[component]
fn VersionRow(
    place: Place,
    version: Version,
    latest: Option<String>,
    current: Option<String>,
    published: bool,
    active_number: Option<u64>,
) -> Element {
    rsx! {
        li {
            Link {
                to: place.with_version((Some(&version.id) != latest.as_ref()).then(|| version.id.clone())),
                aria_current: if current.as_ref() == Some(&version.id) { "true" } else { "false" },
                span { class: "cms-version-line",
                    strong { "v{version.version_number}" }
                    if published {
                        span { class: "cms-badge good", "Published" }
                    } else if active_number.is_none_or(|active| version.version_number > active) {
                        span { class: "cms-badge warn", "Draft" }
                    }
                }
                if let Some(created) = &version.created_at {
                    time { class: "muted", datetime: "{created}", {match created.get(..16) {
                        Some(stamp) => stamp.replace('T', " "),
                        None => created.replace('T', " "),
                    }} }
                }
                if let Some(message) = &version.change_message { span { class: "muted", "{message}" } }
            }
        }
    }
}

#[component]
fn OlderVersions(agent: String, busy: Signal<bool>) -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    rsx! {
        Button { disabled: busy(),
            onclick: move |_| {
                let agent = agent.clone();
                let page = session.peek().versions.versions.len() / client::VERSION_PAGE;
                busy.set(true);
                spawn(async move {
                    match client::versions(&editor.net(), &agent, page).await {
                        Ok(more) => {
                            let mut state = session.write();
                            state.versions.has_more = more.has_more;
                            for version in more.versions {
                                if state.versions.number(&version.id).is_none() { state.versions.versions.push(version); }
                            }
                        }
                        Err(failure) => editor.fail(format!("Couldn't load versions: {failure}")),
                    }
                    busy.set(false);
                });
            },
            if busy() { "Loading versions..." } else { "Show older versions" }
        }
    }
}
