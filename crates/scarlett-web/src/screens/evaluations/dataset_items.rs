use std::collections::BTreeSet;

use dioxus::prelude::*;
use serde_json::Value;

use super::api;
use super::api_transport::encode;
use super::components::EmptyState;
use super::dataset_import::parse_json_items;
use super::models::DatasetItem;
use super::{ScreenContext, project_path};

fn dataset_path(context: &ScreenContext) -> String {
    project_path(
        &context.project_id,
        &format!(
            "/datasets/{}",
            encode(context.dataset_id.as_deref().unwrap_or_default())
        ),
    )
}

fn copy_text(value: String) {
    if let Some(window) = web_sys::window() {
        let _ = window.navigator().clipboard().write_text(&value);
    }
}

#[component]
pub fn ItemRows(
    ctx: ScreenContext,
    items: Vec<DatasetItem>,
    search: String,
    latest: bool,
    refresh: Signal<u64>,
) -> Element {
    let mut selected = use_signal(BTreeSet::<String>::new);
    let mut pending = use_signal(|| false);
    let mut confirming_delete = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let needle = search.to_lowercase();
    let filtered: Vec<DatasetItem> = items
        .iter()
        .filter(|item| {
            needle
                .split_whitespace()
                .all(|term| item.input.to_string().to_lowercase().contains(term))
        })
        .cloned()
        .collect();
    let selected_ids = filtered
        .iter()
        .filter(|item| selected.read().contains(&item.id))
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    let all_selected = !filtered.is_empty()
        && filtered
            .iter()
            .all(|item| selected.read().contains(&item.id));
    if filtered.is_empty() {
        return rsx! {
            EmptyState { message: if search.is_empty() { "No items yet".to_owned() } else { "No items match your search".to_owned() } }
        };
    }
    let all_ids: Vec<String> = filtered.iter().map(|item| item.id.clone()).collect();
    let list_project_id = ctx.project_id.clone();
    let action_project_id = ctx.project_id.clone();
    let action_dataset_id = ctx.dataset_id.clone().unwrap_or_default();
    rsx! {
        if latest && !selected_ids.is_empty() {
            div { class: "form-actions", aria_label: "Selected dataset items",
                span { "{selected_ids.len()} selected" }
                button {
                    r#type: "button",
                    onclick: {
                        let ids = selected_ids.clone();
                        move |_| copy_text(ids.join("\n"))
                    },
                    "Copy selected IDs"
                }
                button {
                    r#type: "button",
                    disabled: *pending.read(),
                    onclick: move |_| confirming_delete.set(true),
                    "Delete selected"
                }
            }
        }
        if *confirming_delete.read() && !selected_ids.is_empty() {
            div { class: "confirm-dialog", role: "alertdialog", aria_label: "Delete selected dataset items",
                h2 { "Delete {selected_ids.len()} items" }
                p { "This soft-deletes the selected items and increments the dataset version. This can't be undone from the latest view." }
                button {
                    r#type: "button",
                    disabled: *pending.read(),
                    onclick: move |_| {
                        confirming_delete.set(false);
                        error.set(None);
                    },
                    "Cancel"
                }
                button {
                    r#type: "button",
                    disabled: *pending.read(),
                    onclick: move |_| {
                        if *pending.read() {
                            return;
                        }
                        pending.set(true);
                        let ids = selected_ids.clone();
                        let project_id = ctx.project_id.clone();
                        let dataset_id = ctx.dataset_id.clone().unwrap_or_default();
                        error.set(None);
                        spawn(async move {
                            let result = api::delete_items(&project_id, &dataset_id, &ids).await;
                            pending.set(false);
                            match result {
                                Ok(()) => {
                                    confirming_delete.set(false);
                                    selected.set(BTreeSet::new());
                                    *refresh.write() += 1;
                                }
                                Err(failure) => error.set(Some(format!("Failed to delete selected items: {failure}"))),
                            }
                        });
                    },
                    if *pending.read() { "Deleting…" } else { "Confirm delete" }
                }
            }
        }
        if let Some(failure) = error.read().as_ref() {
            p { class: "screen-error", role: "alert", "{failure}" }
        }
        table { class: "screen-table",
            thead { tr {
                if latest {
                    th {
                        input {
                            r#type: "checkbox",
                            aria_label: "Select all dataset items",
                            checked: all_selected,
                            onchange: {
                        let all_ids = all_ids.clone();
                        move |_| {
                                confirming_delete.set(false);
                                error.set(None);
                                if all_selected {
                                    selected.set(BTreeSet::new());
                                } else {
                                    selected.set(all_ids.iter().cloned().collect());
                                }
                            }
                    },
                        }
                    }
                }
                th { "ID" }
                th { "Input" }
                th { "Ground Truth" }
                th { "Trajectory" }
                th { "Created" }
            } }
            tbody {
                for item in filtered {
                    tr { key: "{item.id}",
                        if latest {
                            td {
                                input {
                                    r#type: "checkbox",
                                    aria_label: "Select dataset item {item.id}",
                                    checked: selected.read().contains(&item.id),
                                    onchange: {
                                        let id = item.id.clone();
                                        move |_| {
                                            if selected.read().contains(&id) {
                                                            confirming_delete.set(false);
                                                            error.set(None);
                                                selected.write().remove(&id);
                                            } else {
                                                            confirming_delete.set(false);
                                                            error.set(None);
                                                selected.write().insert(id.clone());
                                            }
                                        }
                                    },
                                }
                            }
                        }
                        td { Link { to: project_path(&list_project_id, &format!("/datasets/{}/items/{}", encode(&item.dataset_id), encode(&item.id))), "{item.id}" } }
                        td { "{item.input}" }
                        td { "{item.ground_truth.as_ref().unwrap_or(&Value::Null)}" }
                        td { "{item.expected_trajectory.as_ref().unwrap_or(&Value::Null)}" }
                        td { "{item.created_at}" }
                    }
                }
            }
        }
    }
}

#[component]
pub fn NewItemForm(
    project_id: String,
    dataset_id: String,
    on_created: EventHandler<()>,
) -> Element {
    let mut source = use_signal(|| "{\"input\":{}}".to_owned());
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    rsx! {
        section { class: "screen-panel", aria_labelledby: "new-item-title",
            h2 { id: "new-item-title", "Create dataset item" }
            label { r#for: "new-dataset-item", "Item JSON" }
            textarea {
                id: "new-dataset-item",
                value: source.read().clone(),
                oninput: move |event| {
                    source.set(event.value());
                    error.set(None);
                },
            }
            button {
                r#type: "button",
                disabled: *pending.read(),
                onclick: move |_| {
                    let parsed = parse_json_items(&format!("[{}]", source.read().trim()));
                    let item = match parsed {
                        Ok(mut items) if items.len() == 1 => items.remove(0),
                        Ok(_) => {
                            error.set(Some("Enter exactly one item".to_owned()));
                            return;
                        }
                        Err(failure) => {
                            error.set(Some(failure));
                            return;
                        }
                    };
                    pending.set(true);
                    error.set(None);
                    let project_id = project_id.clone();
                    let dataset_id = dataset_id.clone();
                    spawn(async move {
                        let result = api::add_item(&project_id, &dataset_id, &item).await;
                        pending.set(false);
                        match result {
                            Ok(_) => {
                                source.set("{\"input\":{}}".to_owned());
                                on_created.call(());
                            }
                            Err(failure) => error.set(Some(format!("Failed to create dataset item: {failure}"))),
                        }
                    });
                },
                if *pending.read() { "Creating…" } else { "Create item" }
            }
            if let Some(failure) = error.read().as_ref() {
                p { class: "screen-error", role: "alert", "{failure}" }
            }
        }
    }
}

#[component]
pub fn ItemActions(
    context: ScreenContext,
    item: DatasetItem,
    latest: bool,
    on_deleted: EventHandler<()>,
) -> Element {
    let mut confirming = use_signal(|| false);
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let navigator = use_navigator();
    let copy_item_id = item.id.clone();
    let copy_item_input = item.input.to_string();
    let delete_project_id = context.project_id.clone();
    let delete_dataset_id = context.dataset_id.clone().unwrap_or_default();
    let delete_item_id = item.id.clone();
    let deleted_path = dataset_path(&context);
    rsx! {
        div { class: "form-actions",
            button {
                r#type: "button",
                onclick: {
                    let id = copy_item_id.clone();
                    move |_| copy_text(id.clone())
                },
                "Copy item ID"
            }
            button {
                r#type: "button",
                onclick: {
                    let input = copy_item_input.clone();
                    move |_| copy_text(input.clone())
                },
                "Copy input JSON"
            }
            if latest {
                if !*confirming.read() {
                    button { r#type: "button", onclick: move |_| confirming.set(true), "Delete item" }
                } else {
                    button { r#type: "button", disabled: *pending.read(), onclick: move |_| confirming.set(false), "Cancel delete" }
                    button {
                        r#type: "button",
                        disabled: *pending.read(),
                        onclick: move |_| {
                            let project_id = delete_project_id.clone();
                            let dataset_id = delete_dataset_id.clone();
                            let item_id = delete_item_id.clone();
                            let deleted_path = deleted_path.clone();
                            pending.set(true);
                            error.set(None);
                            spawn(async move {
                                let result = api::delete_item(&project_id, &dataset_id, &item_id).await;
                                pending.set(false);
                                match result {
                                    Ok(()) => {
                                        on_deleted.call(());
                                        navigator.push(deleted_path);
                                    }
                                    Err(failure) => error.set(Some(format!("Failed to delete dataset item: {failure}"))),
                                }
                            });
                        },
                        "Confirm delete"
                    }
                }
            }
        }
        if let Some(failure) = error.read().as_ref() {
            p { class: "screen-error", role: "alert", "{failure}" }
        }
    }
}
