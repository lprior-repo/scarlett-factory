use dioxus::prelude::*;

use super::{
    model::Draft,
    schema::{KINDS, MAX_DEPTH, Variable},
    section::Section,
    widgets::{FieldError, PageTitle, use_editor},
};
use crate::ui::{Button, Icon};

fn change(mut session: Signal<super::session::Session>, edit: impl FnOnce(&mut Draft)) {
    let mut state = session.write();
    edit(&mut state.draft);
    state.draft.sync_schema();
}

fn find(fields: &mut [Variable], key: u64) -> Option<&mut Variable> {
    for field in fields {
        if field.key == key {
            return Some(field);
        }
        if let Some(found) = find(&mut field.children, key) {
            return Some(found);
        }
    }
    None
}

fn remove(fields: &mut Vec<Variable>, key: u64) {
    fields.retain(|field| field.key != key);
    for field in fields {
        remove(&mut field.children, key);
    }
}

#[component]
pub(super) fn VariablesSection() -> Element {
    let session = use_editor().session;
    let state = session.read();
    let fields = state.shown().variables.clone();
    rsx! {
        PageTitle { title: "Variables", subtitle: "Variables are values passed with each request. Use them in instructions and display conditions." }
        FieldError { message: state.problem(Section::Variables, "variables") }
        if fields.is_empty() { p { class: "muted", "None defined" } }
        Fields { fields, depth: 1 }
        Button { icon: Icon::Add,
            onclick: move |_| change(session, |draft| {
                let key = draft.fresh_key();
                draft.variables.push(Variable::blank(key));
            }),
            "Add variable"
        }
    }
}

#[component]
fn Fields(fields: Vec<Variable>, depth: usize) -> Element {
    let session = use_editor().session;
    rsx! {
        ul { class: "cms-variables",
            for field in fields {
                li { key: "{field.key}",
                    Row { field: field.clone() }
                    if !field.children.is_empty() { Fields { fields: field.children.clone(), depth: depth + 1 } }
                    if field.nests() && depth < MAX_DEPTH {
                        Button { icon: Icon::Add,
                            onclick: move |_| change(session, |draft| {
                                let key = draft.fresh_key();
                                if let Some(parent) = find(&mut draft.variables, field.key) {
                                    parent.children.push(Variable::blank(key));
                                }
                            }),
                            "Add nested variable"
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Row(field: Variable) -> Element {
    let session = use_editor().session;
    let key = field.key;
    let update = move |edit: Box<dyn FnOnce(&mut Variable)>| {
        change(session, |draft| {
            if let Some(field) = find(&mut draft.variables, key) {
                edit(field);
            }
        });
    };
    rsx! {
        div { class: "cms-variable",
            input { aria_label: "Variable name", placeholder: "Variable name", value: "{field.name}",
                oninput: move |event| update(Box::new(move |field| field.name = event.value())),
            }
            select { aria_label: "Variable type", value: "{field.kind}",
                onchange: move |event| update(Box::new(move |field| field.set_kind(&event.value()))),
                for (id, label) in KINDS {
                    option { key: "{id}", value: id, selected: id == field.kind, "{label}" }
                }
            }
            label {
                input { r#type: "checkbox", checked: field.optional, onchange: move |event| update(Box::new(move |field| field.optional = event.checked())) }
                "Optional"
            }
            label {
                input { r#type: "checkbox", checked: field.nullable, onchange: move |event| update(Box::new(move |field| field.nullable = event.checked())) }
                "Nullable"
            }
            button { r#type: "button", class: "cms-icon danger", aria_label: "Remove variable",
                onclick: move |_| change(session, |draft| remove(&mut draft.variables, key)),
                {Icon::Cancel.draw()}
            }
        }
    }
}
