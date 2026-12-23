use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::api;

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Dataset {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
struct DatasetList {
    datasets: Vec<Dataset>,
}

#[derive(Serialize)]
struct DatasetUpdate<'a> {
    name: &'a str,
    description: &'a str,
}

#[component]
pub(super) fn DatasetsPage(project_id: String, dataset_id: Option<String>) -> Element {
    let mut reload = use_signal(|| 0_u64);
    let datasets = use_resource({
        let project_id = project_id.clone();
        move || {
            let _reload = reload();
            let project_id = project_id.clone();
            async move {
                let _ = project_id;
                api::get::<DatasetList>("/api/datasets?perPage=100")
                    .await
                    .map(|list| list.datasets)
            }
        }
    });
    let mut name = use_signal(String::new);
    let mut description = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut saving = use_signal(|| false);
    let selected = datasets
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|list| {
            dataset_id
                .as_ref()
                .and_then(|id| list.iter().find(|dataset| &dataset.id == id))
        })
        .cloned();
    let selected_for_effect = selected.clone();

    use_effect(move || {
        if let Some(dataset) = selected_for_effect.clone() {
            name.set(dataset.name);
            description.set(dataset.description);
        }
    });

    let has_selection = dataset_id.is_some();
    rsx! {
        main { class: "dataset-page",
            h1 { "Datasets" }
            div { class: "dataset-layout",
                section { class: "dataset-list", aria_label: "Datasets",
                    h2 { "Available datasets" }
                    match &*datasets.read() {
                        None => rsx! { p { role: "status", "Loading datasets…" } },
                        Some(Err(err)) => rsx! { p { class: "error", role: "alert", "Could not load datasets: {err}" } },
                        Some(Ok(list)) if list.is_empty() => rsx! { p { "No datasets found." } },
                        Some(Ok(list)) => rsx! {
                            ul {
                                for dataset in list {
                                    li { key: "{dataset.id}",
                                        Link { to: crate::Route::Datasets { project_id: project_id.clone(), dataset_id: Some(dataset.id.clone()) }, "{dataset.name}" }
                                    }
                                }
                            }
                        },
                    }
                }
                section { class: "dataset-editor",
                    if !has_selection {
                        p { "Select a dataset to view or edit its details." }
                    } else if let Some(dataset) = selected {
                        h2 { "Edit dataset" }
                        p { "ID: {dataset.id}" }
                        form {
                            onsubmit: move |event| {
                                event.prevent_default();
                                let Some(id) = dataset_id.clone() else { return };
                                let next_name = name();
                                let next_description = description();
                                saving.set(true);
                                error.set(None);
                                spawn(async move {
                                    let result = api::patch::<Dataset>(
                                        &format!("/api/datasets/{}", api::encode(&id)),
                                        &DatasetUpdate { name: &next_name, description: &next_description },
                                    ).await;
                                    match result {
                                        Ok(_) => match api::get::<Dataset>(&format!("/api/datasets/{}", api::encode(&id))).await {
                                            Ok(fresh) => {
                                                name.set(fresh.name);
                                                description.set(fresh.description);
                                                reload += 1;
                                            }
                                            Err(err) => error.set(Some(format!("Saved, but readback failed: {err}"))),
                                        },
                                        Err(err) => error.set(Some(err.to_string())),
                                    }
                                    saving.set(false);
                                });
                            },
                            label { "Name", input { name: "name", value: "{name}", required: true, oninput: move |event| name.set(event.value()) } }
                            label { "Description", textarea { name: "description", value: "{description}", oninput: move |event| description.set(event.value()) } }
                            crate::ui::Button { primary: true, submit: true, disabled: saving(), if saving() { "Saving…" } else { "Save changes" } }
                        }
                        if let Some(message) = error() { p { class: "error", role: "alert", "{message}" } }
                    } else if datasets.read().is_some() {
                        p { class: "error", role: "alert", "Dataset not found." }
                    }
                }
            }
        }
    }
}
