use dioxus::prelude::*;
use serde_json::Value;

use super::{
    model::Draft,
    placeholders::{
        Piece, Suggestion, complete, matching, pieces, suggestions, typed_prefix, utf8_offset,
        utf16_offset,
    },
    widgets::{caret_of, copy, place_caret, toast_error, toast_success},
};
use crate::ui::{Button, Icon};

pub(super) const CONTENT: &str = "prompt-content";
const SUGGESTIONS: &str = "prompt-content-suggestions";

#[derive(Clone, Debug, Default, PartialEq)]
struct Completion {
    caret: Option<usize>,
    active: usize,
}

fn accept(mut draft: Signal<Draft>, mut completion: Signal<Completion>, path: &str) {
    let Some(caret) = completion.peek().caret else {
        return;
    };
    let completed = complete(&draft.peek().form.content, caret, path);
    if let Some((content, caret)) = completed {
        let caret = utf16_offset(&content, caret);
        draft.write().form.content = content;
        place_caret(CONTENT, caret);
    }
    completion.set(Completion::default());
}

fn follow_caret(draft: Signal<Draft>, mut completion: Signal<Completion>) {
    let caret = caret_of(CONTENT).map(|caret| utf8_offset(&draft.peek().form.content, caret));
    if completion.peek().caret != caret {
        completion.set(Completion { caret, active: 0 });
    }
}

fn active_path(paths: &[String], active: usize) -> Option<&str> {
    paths.get(active).map(String::as_str)
}

#[component]
fn CopyButton(draft: Signal<Draft>) -> Element {
    rsx! {
        div { class: "prompt-content-tools",
            Button {
                icon: Icon::Item,
                onclick: move |_| async move {
                    let content = draft.peek().form.content.clone();
                    match copy(&content).await {
                        Ok(()) => toast_success("Copied to clipboard"),
                        Err(error) => {
                            tracing::warn!(?error, "Could not copy the prompt content");
                            toast_error("Failed to copy to clipboard".into());
                        }
                    }
                },
                "Copy"
            }
        }
    }
}

#[component]
fn HighlightLayer(content: String) -> Element {
    rsx! {
        div { class: "prompt-content-layer", "aria-hidden": "true",
            for (index , piece) in pieces(&content).into_iter().enumerate() {
                match piece {
                    Piece::Text(text) => rsx! { span { key: "{index}", "{text}" } },
                    Piece::Variable(text) => rsx! { mark { key: "{index}", "{text}" } },
                }
            }
            "\u{200b}"
        }
    }
}

#[component]
fn SuggestionList(
    draft: Signal<Draft>,
    completion: Signal<Completion>,
    found: Vec<Suggestion>,
    before: String,
    active: usize,
) -> Element {
    rsx! {
        div { class: "prompt-content-layer prompt-content-caret",
            span { class: "prompt-content-before", "aria-hidden": "true", "{before}" }
            span { class: "prompt-content-anchor",
                ul { id: SUGGESTIONS, role: "listbox", aria_label: "Variables",
                    for (index , entry) in found.into_iter().enumerate() {
                        li {
                            key: "{entry.path}", id: "{SUGGESTIONS}-{index}", role: "option",
                            aria_selected: (index == active).to_string(),
                            onmousedown: move |event| {
                                event.prevent_default();
                                accept(draft, completion, &entry.path);
                            },
                            code { "{entry.path}" }
                            span { class: "muted", "{entry.kind}" }
                            if let Some(description) = &entry.description { small { class: "muted", "{description}" } }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ContentInput(
    draft: Signal<Draft>,
    mut completion: Signal<Completion>,
    content: String,
    error: Option<&'static str>,
    is_open: bool,
    active: usize,
    paths: Vec<String>,
) -> Element {
    let follow = move || follow_caret(draft, completion);
    rsx! {
        textarea {
            id: CONTENT, "data-testid": CONTENT,
            placeholder: "Enter prompt block content",
            spellcheck: "false",
            aria_label: "Content", aria_required: "true", aria_invalid: error.is_some().to_string(),
            aria_describedby: if error.is_some() { "prompt-content-error" },
            aria_autocomplete: "list",
            aria_controls: if is_open { SUGGESTIONS },
            "aria-activedescendant": if is_open { format!("{SUGGESTIONS}-{active}") },
            value: "{content}",
            oninput: move |event| {
                let mut draft = draft;
                draft.write().form.content = event.value();
                follow();
            },
            onclick: move |_| follow(),
            onkeyup: move |event| {
                if matches!(event.key(), Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End) {
                    follow();
                }
            },
            onblur: move |_| completion.set(Completion::default()),
            onkeydown: move |event| {
                if !is_open || event.is_composing() {
                    return;
                }
                let count = paths.len();
                match event.key() {
                    Key::ArrowDown => completion.write().active = (active + 1) % count,
                    Key::ArrowUp => completion.write().active = (active + count - 1) % count,
                    Key::Enter | Key::Tab => {
                        if let Some(path) = active_path(&paths, active) {
                            accept(draft, completion, path);
                        }
                    }
                    Key::Escape => completion.set(Completion::default()),
                    _ => return,
                }
                event.prevent_default();
            },
        }
    }
}

#[component]
pub(super) fn ContentEditor(draft: Signal<Draft>, schema: Memo<Value>) -> Element {
    let completion = use_signal(Completion::default);
    let all = use_memo(move || suggestions(&schema.read()));
    let form = draft.read();
    let content = form.form.content.clone();
    let error = form.errors().content;
    let Completion { caret, active } = completion();
    let before = match caret.and_then(|caret| content.get(..caret)) {
        Some(before) => before.to_owned(),
        None => String::new(),
    };
    let found: Vec<Suggestion> = match caret.and_then(|_| typed_prefix(&before)) {
        Some(prefix) => matching(&all.read(), prefix).into_iter().cloned().collect(),
        None => Vec::new(),
    };
    let active = active.min(found.len().saturating_sub(1));
    let choices = found.len();
    let is_open = choices > 0;
    let paths: Vec<String> = found.iter().map(|entry| entry.path.clone()).collect();
    rsx! {
        div { class: "prompt-content", "data-invalid": error.is_some().to_string(),
            CopyButton { draft }
            div { class: "prompt-content-stack",
                HighlightLayer { content: content.clone() }
                ContentInput { draft, completion, content, error, is_open, active, paths }
                if is_open {
                    SuggestionList { draft, completion, found, before, active }
                }
            }
            p { class: "visually-hidden", role: "status",
                if is_open { "{choices} variables to choose from. Use the arrow keys, then Enter." }
            }
            if let Some(error) = error {
                p { id: "prompt-content-error", class: "error", "{error}" }
            }
        }
    }
}
