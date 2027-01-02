use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    client::{Call, PROMPTS, Transport, Verb},
    model::BlockBody,
    widgets::{Editor, Menu, MenuItem, Problem, pause, use_editor, use_listing},
};
use crate::{
    api::encode,
    ui::{Button, Icon},
};

fn prompt_url(id: &str) -> String {
    format!("{PROMPTS}/{}", encode(id))
}

async fn store(
    editor: Editor,
    id: String,
    content: String,
) -> Result<Value, super::client::Failure> {
    editor
        .net()
        .send(Call::send(
            Verb::Patch,
            prompt_url(&id),
            json!({"content": content}),
        ))
        .await
}

#[component]
pub(super) fn SharedPrompt(
    id: String,
    number: usize,
    block: u64,
    conditions: bool,
    has_rules: bool,
    used_by: Vec<String>,
    on_conditions: EventHandler<()>,
) -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    let url = format!("{}?status=draft", prompt_url(&id));
    let mut listing = use_listing(move || Some(url.clone()));
    let mut pending = use_signal(|| None::<String>);
    let mut shown = use_signal(|| None::<String>);
    let mut edited = use_signal(|| false);
    let mut edit = use_signal(|| 0_u64);
    let flushed = id.clone();
    use_drop(move || {
        if let Some(content) = pending.write_unchecked().take() {
            let net = editor.net();
            let call = Call::send(
                Verb::Patch,
                prompt_url(&flushed),
                json!({"content": content}),
            );
            wasm_bindgen_futures::spawn_local(async move {
                if let Err(error) = net.send(call).await {
                    tracing::error!(%error, "Could not save the shared prompt");
                }
            });
        }
    });
    let mut remove = move || {
        session
            .write()
            .draft
            .blocks
            .retain(|entry| entry.key != block);
    };
    let loaded = listing.read();
    let details = match &*loaded {
        None => {
            return rsx! { p { class: "muted", role: "status", "Loading prompt block..." } };
        }
        Some(Err(failure)) if failure.status == Some(404) => {
            return rsx! {
                p { class: "error", role: "alert", "Prompt block not found (ID: {id})" }
                Button { onclick: move |_| remove(), "Remove Block {number} from instructions" }
            };
        }
        Some(Err(failure)) if failure.status == Some(403) => {
            return rsx! { Problem { failure: failure.clone(), what: "this prompt block", retry: move |()| listing.restart() } };
        }
        Some(Err(failure)) => {
            return rsx! {
                p { class: "error", role: "alert", "Couldn't load this prompt block. {failure}" }
                div { class: "actions",
                    Button { icon: Icon::Refresh, onclick: move |_| listing.restart(), "Try again" }
                    Button { onclick: move |_| remove(), "Remove Block {number} from instructions" }
                }
            };
        }
        Some(Ok(details)) => details,
    };
    let name = details["name"].as_str().unwrap_or(&id).to_owned();
    let content =
        shown().unwrap_or_else(|| details["content"].as_str().unwrap_or_default().to_owned());
    let active = details["activeVersionId"].as_str();
    let ahead = edited()
        || details["hasDraft"] == Value::Bool(true)
        || details["resolvedVersionId"]
            .as_str()
            .is_some_and(|resolved| active.is_some_and(|active| active != resolved));
    let project = session.read().project.clone();
    let open_url = format!(
        "/cms/prompts/{}/edit?project={}",
        encode(&id),
        encode(&project)
    );
    let copied = content.clone();
    let target = id.clone();
    rsx! {
        div { class: "cms-block-head",
            strong { "{name}" }
            span { class: "muted", "Block {number}" }
            if active.is_none() {
                span { class: "cms-badge warn", title: "This block is skipped at runtime until it is published.", "Draft" }
            } else if ahead {
                span { class: "cms-badge warn", title: "Runtime uses the last published version until these edits are published.", "Unpublished edits" }
            }
            if has_rules { span { class: "cms-badge", "Only when its conditions match" } }
            Menu { label: "Open actions for {name}",
                MenuItem { onclick: move |()| { navigator().push(open_url.as_str()); }, "Open prompt" }
                if conditions { MenuItem { onclick: move |()| on_conditions.call(()), "Display conditions" } }
                MenuItem {
                    onclick: move |()| if let Some(entry) = session.write().draft.block_mut(block) {
                        entry.body = BlockBody::Text(copied.clone());
                    },
                    "Copy text into instructions"
                }
                MenuItem { danger: true, onclick: move |()| remove(), "Remove from instructions" }
            }
        }
        if active.is_none() {
            p { class: "muted", "This block is skipped at runtime until it is published." }
        } else if ahead {
            p { class: "muted", "Runtime uses the last published version until these edits are published." }
        }
        if content.trim().is_empty() { p { class: "warning", "Referenced block is empty" } }
        textarea { class: "cms-code", rows: "6", aria_label: "{name} content", value: "{content}",
            oninput: move |event| {
                let content = event.value();
                shown.set(Some(content.clone()));
                pending.set(Some(content));
                edit += 1;
                let turn = edit();
                let id = target.clone();
                spawn(async move {
                    pause(500).await;
                    if edit() != turn { return; }
                    let Some(content) = pending.take() else { return };
                    match store(editor, id, content.clone()).await {
                        Ok(_) => edited.set(true),
                        Err(failure) => {
                            if pending.peek().is_none() { pending.set(Some(content)); }
                            editor.fail(format!("Failed to save prompt block: {failure}"));
                        }
                    }
                });
            },
        }
        if !used_by.is_empty() { p { class: "muted", {format!("Used by {}", used_by.join(", "))} } }
    }
}
