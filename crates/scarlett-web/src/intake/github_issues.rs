use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api;

const ITEMS: &str = "/web/intake/items";
const IMPORT: &str = "/web/intake/items/import";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    items: Vec<Item>,
    failures: Vec<Failure>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Failure {
    integration_id: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    integration_id: String,
    source_id: Option<String>,
    title: Option<String>,
    external_source: Option<Reference>,
    metadata: Value,
}

#[derive(Deserialize)]
struct Reference {
    #[serde(rename = "type")]
    kind: String,
}

#[component]
pub(super) fn GithubIssues(project: String) -> Element {
    let mut cursor = use_signal(|| None::<String>);
    let mut page = use_resource({
        let project = project.clone();
        move || {
            let project = project.clone();
            let path = cursor().map_or_else(|| ITEMS.to_owned(), |cursor| {
                format!("{ITEMS}?cursor={}", api::encode(&cursor))
            });
            async move { api::get_project::<Page>(&path, &project).await }
        }
    });
    rsx! {
        section { aria_label: "GitHub issues",
            h2 { "Import GitHub issues" }
            match &*page.read() {
                None => rsx! { p { role: "status", "Loading GitHub issues…" } },
                Some(Err(error)) => rsx! {
                    p { role: "alert", "Couldn’t load GitHub issues: {error}" }
                    button { r#type: "button", onclick: move |_| page.restart(), "Retry" }
                },
                Some(Ok(page)) => rsx! {
                    for failure in page.failures.iter().filter(|failure| failure.integration_id == "github") {
                        p { role: "alert", "Couldn’t load GitHub issues: {failure.message}" }
                    }
                    ul {
                        for item in page.items.iter().filter(|item| item.integration_id == "github" && item.external_source.as_ref().is_some_and(|source| source.kind == "issue")) {
                            if let (Some(number), Some(source_id), Some(title)) = (item.metadata["number"].as_u64(), &item.source_id, &item.title) {
                                Issue { key: "{source_id}:{number}", project: project.clone(), source_id: source_id.clone(), title: title.clone(), number }
                            }
                        }
                    }
                    if let Some(next) = &page.next_cursor {
                        button { r#type: "button", onclick: { let next = next.clone(); move |_| cursor.set(Some(next.clone())) }, "Next page" }
                    }
                    if cursor.read().is_some() {
                        button { r#type: "button", onclick: move |_| cursor.set(None), "First page" }
                    }
                },
            }
        }
    }
}

#[component]
fn Issue(project: String, source_id: String, title: String, number: u64) -> Element {
    let mut pending = use_signal(|| false);
    let mut imported = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    rsx! {
        li {
            span { "{title} (#{number})" }
            button {
                r#type: "button", disabled: pending() || imported(),
                onclick: move |_| {
                    if pending() || imported() { return; }
                    pending.set(true);
                    failure.set(None);
                    let (project, source_id) = (project.clone(), source_id.clone());
                    spawn(async move {
                        let body = json!({"sourceId":source_id,"number":number});
                        match api::post_project::<Value>(IMPORT, &project, &body).await {
                            Ok(_) => imported.set(true),
                            Err(error) => failure.set(Some(error.to_string())),
                        }
                        pending.set(false);
                    });
                },
                if imported() { "Imported" } else if pending() { "Importing…" } else { "Import" }
            }
            if let Some(message) = failure() {
                p { role: "alert", "{message}" }
            }
        }
    }
}
