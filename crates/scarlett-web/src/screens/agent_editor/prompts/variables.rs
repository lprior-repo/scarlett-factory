use dioxus::prelude::*;

use super::{
    model::Draft,
    schema::{self, FieldType, MAX_DEPTH, Variable},
    widgets::focus_next,
};
use crate::ui::{Button, Icon};

const ADD_VARIABLE: &str = "prompt-add-variable";

fn name_id(path: &[usize]) -> String {
    let mut id = "prompt-variable".to_owned();
    for index in path {
        id.push('-');
        id.push_str(&index.to_string());
    }
    id
}

fn add(mut draft: Signal<Draft>, parent: &[usize], length: usize) {
    schema::add(draft.write().form.variables.get_or_insert_default(), parent);
    let mut added = parent.to_vec();
    added.push(length);
    focus_next(name_id(&added));
}

fn update(mut draft: Signal<Draft>, path: &[usize], change: impl FnOnce(&mut Variable)) {
    schema::update(
        draft.write().form.variables.get_or_insert_default(),
        path,
        change,
    );
}

fn remove(mut draft: Signal<Draft>, path: &[usize], siblings: usize) {
    schema::remove(draft.write().form.variables.get_or_insert_default(), path);
    let Some((index, parent)) = path.split_last() else {
        return;
    };
    let id = if siblings > 1 {
        let mut next = parent.to_vec();
        next.push((*index).min(siblings - 2));
        name_id(&next)
    } else if parent.is_empty() {
        ADD_VARIABLE.to_owned()
    } else {
        name_id(parent)
    };
    focus_next(id);
}

#[component]
pub(super) fn VariablesEditor(draft: Signal<Draft>) -> Element {
    let variables = match &draft.read().form.variables {
        Some(variables) => variables.clone(),
        None => Vec::new(),
    };
    let length = variables.len();
    rsx! {
        div { class: "prompt-variables",
            if !variables.is_empty() {
                VariableRows { draft, variables, parent: Vec::new() }
            }
            button {
                r#type: "button", class: "action", id: ADD_VARIABLE,
                onclick: move |_| add(draft, &[], length),
                {Icon::Add.draw()} "Add variable"
            }
        }
    }
}

#[component]
fn VariableRows(draft: Signal<Draft>, variables: Vec<Variable>, parent: Vec<usize>) -> Element {
    let siblings = variables.len();
    rsx! {
        ul { aria_label: if parent.is_empty() { "Variables" } else { "Nested variables" },
            for (index , variable) in variables.into_iter().enumerate() {
                li { key: "{index}",
                    VariableRow { draft, variable, path: parent.iter().copied().chain([index]).collect::<Vec<_>>(), siblings }
                }
            }
        }
    }
}

#[component]
fn VariableRow(
    draft: Signal<Draft>,
    variable: Variable,
    path: Vec<usize>,
    siblings: usize,
) -> Element {
    let id = name_id(&path);
    let children = variable.children().to_vec();
    let length = children.len();
    let can_nest = variable.kind.nests() && path.len() <= MAX_DEPTH;
    let (named, typed, removed, optional, nullable, nested) = (
        path.clone(),
        path.clone(),
        path.clone(),
        path.clone(),
        path.clone(),
        path.clone(),
    );
    rsx! {
        div { class: "prompt-variable-line",
            input {
                id, r#type: "text", aria_label: "Variable name", placeholder: "Variable name", autocomplete: "off", spellcheck: "false",
                value: "{variable.name}",
                oninput: move |event| update(draft, &named, |variable| variable.name = event.value()),
            }
            select {
                aria_label: "Type",
                onchange: move |event| {
                    if let Some(kind) = FieldType::parse(&event.value()) {
                        update(draft, &typed, |variable| variable.set_kind(kind));
                    }
                },
                for kind in FieldType::ALL {
                    option { key: "{kind.id()}", value: kind.id(), selected: kind == variable.kind, "{kind.label()}" }
                }
            }
            button {
                r#type: "button", class: "prompt-icon", aria_label: "Remove variable", title: "Remove variable",
                onclick: move |_| remove(draft, &removed, siblings),
                {Icon::Cancel.draw()}
            }
        }
        div { class: "prompt-variable-flags",
            label {
                input {
                    r#type: "checkbox", checked: variable.optional,
                    onchange: move |event| update(draft, &optional, |variable| variable.optional = event.checked()),
                }
                "Optional"
            }
            label {
                input {
                    r#type: "checkbox", checked: variable.nullable,
                    onchange: move |event| update(draft, &nullable, |variable| variable.nullable = event.checked()),
                }
                "Nullable"
            }
        }
        if can_nest {
            div { class: "prompt-variable-nested",
                if !children.is_empty() {
                    VariableRows { draft, variables: children, parent: path }
                }
                Button { icon: Icon::Add, onclick: move |_| add(draft, &nested, length), "Add nested variable" }
            }
        }
    }
}
