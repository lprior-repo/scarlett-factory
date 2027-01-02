use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    client::{AGENTS, Call, PROMPTS, Transport, Verb},
    model::{Block, BlockBody},
    picker::PromptPicker,
    rule_builder::ConditionsDialog,
    section::Section,
    shared_prompt::SharedPrompt,
    widgets::{Dialog, FieldError, Listing, ListingState, Menu, MenuItem, PageTitle, use_editor, use_listing},
};
use crate::ui::{Button, Field, Icon};

#[derive(Clone, Copy, PartialEq)]
enum Open {
    Nothing,
    Conditions(u64),
    SaveAs(u64),
    Picker,
}

fn users_of(raw: &Value, prompt: &str, own: Option<&str>) -> Vec<String> {
    raw.get("agents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|agent| agent.get("id").and_then(Value::as_str) != own)
        .filter(|agent| {
            agent
                .get("instructions")
                .and_then(Value::as_array)
                .is_some_and(|blocks| {
                    blocks.iter().any(|block| {
                        block.get("type").and_then(Value::as_str) == Some("prompt_block_ref")
                            && block.get("id").and_then(Value::as_str) == Some(prompt)
                    })
                })
        })
        .filter_map(|agent| agent.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

#[component]
pub(super) fn InstructionsSection() -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    let mut open = use_signal(|| Open::Nothing);
    let mut dragging = use_signal(|| None::<u64>);
    let agents = use_listing(|| Some(format!("{AGENTS}?perPage=100")));
    let state = session.read();
    let draft = state.shown();
    let schema = draft.schema.clone();
    let has_variables = draft.has_variables();
    let locked = editor.is_locked();
    let count = draft.blocks.len();
    let rows = draft.blocks.iter().enumerate().map(|(index, block)| {
        instruction_row(
            block,
            index,
            count,
            has_variables,
            locked,
            agents,
            session,
            state.agent.as_deref(),
            open,
            dragging,
        )
    });
    rsx! {
        PageTitle { title: "Instructions", subtitle: "Write what the agent should do. Blocks are joined in order.",
            Menu { label: "Add block", text: "Add block", icon: Icon::Add,
                MenuItem { onclick: move |()| { session.write().draft.add_block(BlockBody::Text(String::new()), None); }, "Text" }
                MenuItem { onclick: move |()| open.set(Open::Picker), "Shared prompt" }
            }
        }
        FieldError { message: state.problem(Section::Instructions, "instructions") }
        if draft.blocks.iter().any(|block| matches!(&block.body, BlockBody::Shared(_))) {
            ListingState { listing: agents, what: "agents using shared prompts", children: rsx! {} }
        }
        if count == 0 { p { class: "muted", "No instruction blocks yet. Add one to get started." } }
        ol { class: "cms-blocks", {rows} }
        OpenDialog { open, schema }
    }
}

fn text_body(
    content: &str,
    key: u64,
    number: usize,
    conditions: bool,
    has_rules: bool,
    mut session: Signal<super::session::Session>,
    mut open: Signal<Open>,
) -> Element {
    let can_save = !content.trim().is_empty();
    rsx! {
        div { class: "cms-block-head",
            strong { "Block {number}" }
            if has_rules { span { class: "cms-badge", "Only when its conditions match" } }
            Menu { label: "Actions for Block {number}",
                if conditions {
                    MenuItem { onclick: move |()| open.set(Open::Conditions(key)), "Display conditions" }
                }
                if can_save {
                    MenuItem { onclick: move |()| open.set(Open::SaveAs(key)), "Save as prompt block" }
                }
                MenuItem { danger: true, onclick: move |()| session.write().draft.blocks.retain(|block| block.key != key), "Delete block" }
            }
        }
        textarea { class: "cms-code", rows: "6", aria_label: "Block {number} content", placeholder: "Enter instructions for the agent",
            value: "{content}",
            oninput: move |event| if let Some(block) = session.write().draft.block_mut(key) {
                block.body = BlockBody::Text(event.value());
            },
        }
    }
}

fn shared_body(
    id: &str,
    key: u64,
    number: usize,
    conditions: bool,
    has_rules: bool,
    own: Option<&str>,
    agents: Listing,
    mut open: Signal<Open>,
) -> Element {
    let loaded = agents.read();
    let used_by = match loaded.as_ref() {
        Some(Ok(raw)) => users_of(raw, id, own),
        Some(Err(_)) | None => Vec::new(),
    };
    rsx! {
        SharedPrompt { key: "{id}", id: id.to_owned(), number, block: key, conditions, has_rules, used_by,
            on_conditions: move |()| open.set(Open::Conditions(key)),
        }
    }
}

fn instruction_row(
    block: &Block,
    index: usize,
    count: usize,
    has_variables: bool,
    locked: bool,
    agents: Listing,
    mut session: Signal<super::session::Session>,
    own: Option<&str>,
    mut open: Signal<Open>,
    mut dragging: Signal<Option<u64>>,
) -> Element {
    let key = block.key;
    let number = index + 1;
    let has_rules = block.rules.is_some();
    let conditions = has_variables || has_rules;
    let body = match &block.body {
        BlockBody::Text(content) => {
            text_body(content, key, number, conditions, has_rules, session, open)
        }
        BlockBody::Shared(id) => {
            shared_body(id, key, number, conditions, has_rules, own, agents, open)
        }
    };
    rsx! {
        li { key: "{key}", class: "cms-block", "data-dragging": (dragging() == Some(key)).to_string(),
            ondragover: move |event| if dragging().is_some() { event.prevent_default(); },
            ondrop: move |event| {
                event.prevent_default();
                if let Some(from) = dragging.take() { session.write().draft.move_block(from, index); }
            },
            button { r#type: "button", class: "cms-grip", draggable: (!locked).to_string(), aria_label: "Drag Block {number}",
                title: "Drag, or press the up and down arrow keys, to reorder",
                ondragstart: move |_| dragging.set(Some(key)),
                ondragend: move |_| dragging.set(None),
                onkeydown: move |event| {
                    let to = match event.key() {
                        Key::ArrowUp if index > 0 => index - 1,
                        Key::ArrowDown if index + 1 < count => index + 1,
                        _ => return,
                    };
                    event.prevent_default();
                    session.write().draft.move_block(key, to);
                },
                {Icon::Menu.draw()}
            }
            div { class: "cms-block-body", {body} }
        }
    }
}

#[component]
fn OpenDialog(open: Signal<Open>, schema: Option<Value>) -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    let state = session.read();
    let block = |key: u64| -> Option<(usize, &Block)> {
        state
            .draft
            .blocks
            .iter()
            .enumerate()
            .find(|(_, block)| block.key == key)
    };
    let close = move |()| open.set(Open::Nothing);
    match open() {
        Open::Nothing => rsx! {},
        Open::Conditions(key) => match block(key) {
            Some((index, block)) => rsx! {
                ConditionsDialog { name: "Block {index + 1}", schema, rules: block.rules.clone(), on_close: close,
                    on_change: move |rules| if let Some(block) = session.write().draft.block_mut(key) { block.rules = rules; },
                }
            },
            None => rsx! {},
        },
        Open::SaveAs(key) => match block(key) {
            Some((
                _,
                Block {
                    body: BlockBody::Text(content),
                    ..
                },
            )) => rsx! {
                SaveAsPrompt { block: key, content: content.clone(), on_close: close }
            },
            _ => rsx! {},
        },
        Open::Picker => rsx! {
            PromptPicker { on_close: close,
                on_pick: move |id| {
                    session.write().draft.add_block(BlockBody::Shared(id), None);
                    open.set(Open::Nothing);
                },
            }
        },
    }
}

#[component]
fn SaveAsPrompt(block: u64, content: String, on_close: EventHandler<()>) -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    let mut name = use_signal(String::new);
    let mut description = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let submit = move |event: FormEvent| {
        event.prevent_default();
        if busy() {
            return;
        }
        if name.read().trim().is_empty() {
            error.set(Some("Name is required".into()));
            return;
        }
        let mut body = json!({"name": name.read().trim(), "content": content});
        if !description.read().trim().is_empty()
            && let Some(fields) = body.as_object_mut()
        {
            fields.insert("description".into(), json!(description.read().trim()));
        }
        busy.set(true);
        error.set(None);
        spawn(async move {
            let created = editor
                .net()
                .send(Call::send(Verb::Post, PROMPTS, body))
                .await;
            busy.set(false);
            match created {
                Ok(Value::Object(mut created)) => match created.remove("id") {
                    Some(Value::String(id)) => {
                        if let Some(block) = session.write().draft.block_mut(block) {
                            block.body = BlockBody::Shared(id);
                            block.rules = None;
                        }
                        editor.say("Prompt block created");
                        on_close.call(());
                    }
                    Some(_) | None => {
                        error.set(Some("Failed to create prompt block".into()));
                    }
                },
                Ok(_) => error.set(Some("Failed to create prompt block".into())),
                Err(failure) => {
                    error.set(Some(format!("Failed to create prompt block: {failure}")));
                }
            }
        });
    };
    rsx! {
        Dialog { title: "Save as prompt block", description: "Create a reusable prompt block from this content.", on_close,
            form { class: "form-stack", novalidate: true, onsubmit: submit,
                Field { id: "prompt-name", label: "Name",
                    input { id: "prompt-name", placeholder: "e.g. Tone guidelines", value: "{name}", oninput: move |event| name.set(event.value()) }
                }
                Field { id: "prompt-description", label: "Description (optional)",
                    input { id: "prompt-description", placeholder: "Brief description", value: "{description}", oninput: move |event| description.set(event.value()) }
                }
                FieldError { message: error() }
                div { class: "actions",
                    Button { onclick: move |_| on_close.call(()), "Cancel" }
                    Button { primary: true, submit: true, disabled: busy(), if busy() { "Saving..." } else { "Save as prompt block" } }
                }
            }
        }
    }
}
