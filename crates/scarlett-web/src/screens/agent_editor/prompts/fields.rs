use dioxus::prelude::*;
use serde_json::Value;

use super::{
    conditions::DisplayConditions,
    content::{CONTENT, ContentEditor},
    model::{Draft, Form},
    variables::VariablesEditor,
    widgets::{focus_next, toast_error},
};

const NAME: &str = "prompt-name";
const DESCRIPTION: &str = "prompt-description";

pub(super) fn submit(mut draft: Signal<Draft>) -> Option<Form> {
    let form = draft.write().submit();
    if form.is_none() {
        let errors = draft.peek().errors();
        if let Some(error) = &errors.rules {
            toast_error(error.clone());
        } else {
            toast_error("Please fill in all required fields".into());
        }
        let first = if errors.name.is_some() {
            NAME
        } else if errors.description.is_some() {
            DESCRIPTION
        } else {
            CONTENT
        };
        focus_next(first.to_owned());
    }
    form
}

pub(super) fn use_schema(draft: Signal<Draft>) -> Memo<Value> {
    use_memo(move || match draft.read().form.schema() {
        Some(schema) => schema,
        None => Value::Null,
    })
}

#[component]
pub(super) fn Section(
    id: &'static str,
    title: String,
    subtitle: String,
    children: Element,
) -> Element {
    rsx! {
        section { class: "prompt-section", aria_labelledby: id,
            header {
                h2 { id, "{title}" }
                p { class: "muted", "{subtitle}" }
            }
            {children}
        }
    }
}

#[component]
pub(super) fn Details(draft: Signal<Draft>) -> Element {
    let shown = draft.read();
    let errors = shown.errors();
    rsx! {
        Section { id: "prompt-details-title", title: "Configuration", subtitle: "Define your prompt block's name and description.",
            div { class: "field",
                label { r#for: NAME, "Name" span { class: "prompt-required", "aria-hidden": "true", " *" } }
                input {
                    id: NAME, r#type: "text", placeholder: "My Prompt Block", autocomplete: "off",
                    aria_required: "true", aria_invalid: errors.name.is_some().to_string(),
                    aria_describedby: if errors.name.is_some() { "prompt-name-error" },
                    value: "{shown.form.name}",
                    oninput: move |event| draft.write().form.name = event.value(),
                }
                if let Some(error) = errors.name { p { id: "prompt-name-error", class: "error", "{error}" } }
            }
            div { class: "field",
                label { r#for: DESCRIPTION, "Description" }
                textarea {
                    id: DESCRIPTION, rows: "3", placeholder: "Describe what this prompt block does",
                    aria_invalid: errors.description.is_some().to_string(),
                    aria_describedby: if errors.description.is_some() { "prompt-description-error" },
                    value: "{shown.form.description}",
                    oninput: move |event| draft.write().form.description = event.value(),
                }
                if let Some(error) = errors.description { p { id: "prompt-description-error", class: "error", "{error}" } }
            }
        }
    }
}

#[component]
pub(super) fn Variables(draft: Signal<Draft>) -> Element {
    rsx! {
        Section {
            id: "prompt-variables-title", title: "Variables",
            subtitle: "Define variables for this prompt block. Use {{{{variableName}}}} syntax in your content.",
            VariablesEditor { draft }
        }
    }
}

#[component]
pub(super) fn Content(draft: Signal<Draft>, schema: Memo<Value>) -> Element {
    rsx! {
        section { class: "prompt-content-section", aria_labelledby: "prompt-content-title",
            header {
                div {
                    h2 { id: "prompt-content-title", "Content" }
                    p { class: "muted", "Write the prompt block content. Use {{{{variableName}}}} for template variables." }
                }
                DisplayConditions { draft, schema }
            }
            ContentEditor { draft, schema }
        }
    }
}

#[component]
pub(super) fn EditLayout(
    sidebar: Element,
    actions: Option<Element>,
    notice: Option<Element>,
    children: Element,
) -> Element {
    rsx! {
        div { class: "prompt-editor",
            div { class: "prompt-sidebar",
                div { class: "prompt-sections", {sidebar} }
                if let Some(actions) = actions { div { class: "prompt-save", {actions} } }
            }
            div { class: "prompt-main",
                {notice}
                {children}
            }
        }
    }
}

#[component]
pub(super) fn Crumbs(list: String, current: String, children: Element) -> Element {
    rsx! {
        header { class: "prompt-header",
            nav { aria_label: "Breadcrumb",
                ol { class: "prompt-crumbs",
                    li { Link { to: list, "Prompts" } }
                    li { aria_current: "page", "{current}" }
                }
            }
            {children}
        }
    }
}
