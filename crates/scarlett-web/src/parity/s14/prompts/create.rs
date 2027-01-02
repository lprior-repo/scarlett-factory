use dioxus::{core::spawn_forever, prelude::*};

use super::{
    address,
    api::Client,
    fields::{Content, Crumbs, Details, EditLayout, Variables, submit, use_schema},
    model::Draft,
    widgets::{Toasts, toast_error, toast_success},
};
use crate::ui::{Button, Icon};

#[component]
pub(super) fn CreateScreen(project_id: String) -> Element {
    let draft = use_signal(Draft::default);
    let schema = use_schema(draft);
    let mut writing = use_signal(|| false);
    let navigator = use_navigator();
    let list = address::list(&project_id, None);
    let create = move |_| {
        if *writing.peek() {
            return;
        }
        let Some(form) = submit(draft) else { return };
        writing.set(true);
        let client = Client::browser(&project_id);
        spawn_forever(async move {
            let result = client.create(&form.params()).await;
            let is_open = writing.try_write().is_ok_and(|mut writing| {
                *writing = false;
                true
            });
            match result {
                Ok(block) => {
                    toast_success("Prompt block created successfully");
                    if is_open {
                        navigator.push(address::edit(client.project(), &block.id, None));
                    }
                }
                Err(error) => toast_error(format!("Failed to create prompt block: {error}")),
            }
        });
    };
    rsx! {
        main { class: "prompt-page", "data-testid": "prompt-create-page",
            Crumbs { list, current: "Create prompt block" }
            h1 { class: "visually-hidden", "Create prompt block" }
            EditLayout {
                sidebar: rsx! { Details { draft } Variables { draft } },
                actions: rsx! {
                    Button { primary: true, icon: Icon::Done, disabled: writing(), test_id: "prompt-create", onclick: create,
                        if writing() { "Creating…" } else { "Create prompt block" }
                    }
                },
                Content { draft, schema }
            }
            Toasts {}
        }
    }
}
