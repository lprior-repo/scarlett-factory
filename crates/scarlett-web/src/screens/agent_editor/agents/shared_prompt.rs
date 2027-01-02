use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    client::{Call, Failure, PROMPTS, Transport, Verb},
    model::BlockBody,
    session::Session,
    widgets::{Editor, Listing, Menu, MenuItem, Problem, pause, use_editor, use_listing},
};
use crate::{
    api::encode,
    ui::{Button, Icon},
};

fn prompt_url(id: &str) -> String {
    format!("{PROMPTS}/{}", encode(id))
}

async fn store(editor: Editor, id: String, content: &str) -> Result<Value, super::client::Failure> {
    editor
        .net()
        .send(Call::send(
            Verb::Patch,
            prompt_url(&id),
            json!({"content": content}),
        ))
        .await
}

#[derive(Clone, Copy)]
struct PromptSignals {
    pending: Signal<Option<String>>,
    shown: Signal<Option<String>>,
    edited: Signal<bool>,
    edit: Signal<u64>,
}

fn flush(editor: Editor, id: &str, mut pending: Signal<Option<String>>) {
    if let Some(content) = pending.write_unchecked().take() {
        let net = editor.net();
        let call = Call::send(Verb::Patch, prompt_url(id), json!({"content": content}));
        wasm_bindgen_futures::spawn_local(async move {
            if let Err(error) = net.send(call).await {
                tracing::error!(%error, "Could not save the shared prompt");
            }
        });
    }
}

fn remove_block(mut session: Signal<Session>, block: u64) {
    session
        .write()
        .draft
        .blocks
        .retain(|entry| entry.key != block);
}

fn prompt_details<'a>(
    loaded: &'a Option<Result<Value, Failure>>,
    id: &str,
    number: usize,
    mut listing: Listing,
    session: Signal<Session>,
    block: u64,
) -> Result<&'a Value, Element> {
    match loaded {
        None => Err(rsx! { p { class: "muted", role: "status", "Loading prompt block..." } }),
        Some(Err(failure)) if failure.status == Some(404) => Err(rsx! {
            p { class: "error", role: "alert", "Prompt block not found (ID: {id})" }
            Button { onclick: move |_| remove_block(session, block), "Remove Block {number} from instructions" }
        }),
        Some(Err(failure)) if failure.status == Some(403) => Err(rsx! {
            Problem { failure: failure.clone(), what: "this prompt block", retry: move |()| listing.restart() }
        }),
        Some(Err(failure)) => Err(rsx! {
            p { class: "error", role: "alert", "Couldn't load this prompt block. {failure}" }
            div { class: "actions",
                Button { icon: Icon::Refresh, onclick: move |_| listing.restart(), "Try again" }
                Button { onclick: move |_| remove_block(session, block), "Remove Block {number} from instructions" }
            }
        }),
        Some(Ok(details)) => Ok(details),
    }
}

fn prompt_flags(details: &Value, edited: bool) -> (Option<&str>, bool) {
    let active = details.get("activeVersionId").and_then(Value::as_str);
    let resolved = details.get("resolvedVersionId").and_then(Value::as_str);
    let ahead = edited
        || details.get("hasDraft") == Some(&Value::Bool(true))
        || resolved.is_some_and(|resolved| active.is_some_and(|active| active != resolved));
    (active, ahead)
}

async fn save_edit(editor: Editor, id: String, mut signals: PromptSignals, turn: u64) {
    pause(500).await;
    if (signals.edit)() != turn {
        return;
    }
    let Some(content) = (signals.pending).take() else {
        return;
    };
    match store(editor, id, &content).await {
        Ok(_) => (signals.edited).set(true),
        Err(failure) => {
            if (signals.pending).peek().is_none() {
                (signals.pending).set(Some(content));
            }
            editor.fail(format!("Failed to save prompt block: {failure}"));
        }
    }
}

fn change_content(editor: Editor, target: String, content: String, mut signals: PromptSignals) {
    (signals.shown).set(Some(content.clone()));
    (signals.pending).set(Some(content));
    (signals.edit) += 1;
    let turn = (signals.edit)();
    spawn(save_edit(editor, target, signals, turn));
}

fn prompt_header(
    name: &str,
    number: usize,
    active: Option<&str>,
    ahead: bool,
    has_rules: bool,
    conditions: bool,
    on_conditions: EventHandler<()>,
    mut session: Signal<Session>,
    block: u64,
    open_url: String,
    copied: String,
) -> Element {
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
                MenuItem { danger: true, onclick: move |()| remove_block(session, block), "Remove from instructions" }
            }
        }
    }
}

fn prompt_notices(active: Option<&str>, ahead: bool, content: &str) -> Element {
    rsx! {
        if active.is_none() {
            p { class: "muted", "This block is skipped at runtime until it is published." }
        } else if ahead {
            p { class: "muted", "Runtime uses the last published version until these edits are published." }
        }
        if content.trim().is_empty() { p { class: "warning", "Referenced block is empty" } }
    }
}

fn prompt_editor(
    editor: Editor,
    target: String,
    name: &str,
    content: String,
    signals: PromptSignals,
) -> Element {
    rsx! {
        textarea { class: "cms-code", rows: "6", aria_label: "{name} content", value: "{content}",
            oninput: move |event| change_content(editor, target.clone(), event.value(), signals),
        }
    }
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
    let session = editor.session;
    let url = format!("{}?status=draft", prompt_url(&id));
    let mut listing = use_listing(move || Some(url.clone()));
    let signals = PromptSignals {
        pending: use_signal(|| None::<String>),
        shown: use_signal(|| None::<String>),
        edited: use_signal(|| false),
        edit: use_signal(|| 0_u64),
    };
    let flushed = id.clone();
    use_drop(move || flush(editor, &flushed, signals.pending));
    let loaded = listing.read();
    let details = match prompt_details(&loaded, &id, number, listing, session, block) {
        Ok(details) => details,
        Err(element) => return element,
    };
    let name = match details.get("name").and_then(Value::as_str) {
        Some(name) => name,
        None => id.as_str(),
    };
    let content = match (signals.shown)() {
        Some(content) => content,
        None => match details.get("content").and_then(Value::as_str) {
            Some(content) => content.to_owned(),
            None => String::new(),
        },
    };
    let (active, ahead) = prompt_flags(details, (signals.edited)());
    let open_url = {
        let state = session.read();
        format!(
            "/cms/prompts/{}/edit?project={}",
            encode(&id),
            encode(&state.project)
        )
    };
    let copied = content.clone();
    let id_for_editor = id.clone();
    rsx! {
        {prompt_header(name, number, active, ahead, has_rules, conditions, on_conditions, session, block, open_url, copied)}
        {prompt_notices(active, ahead, &content)}
        {prompt_editor(editor, id_for_editor, name, content.clone(), signals)}
        if !used_by.is_empty() { p { class: "muted", {format!("Used by {}", used_by.join(", "))} } }
    }
}
