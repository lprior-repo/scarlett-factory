use std::collections::BTreeMap;

use dioxus::prelude::*;

mod api;
mod api_transport;
mod components;
mod csv;
mod dataset_edit;
mod dataset_import;
mod dataset_items;
mod models;
mod url;
mod views_datasets;
mod views_experiments;
pub(crate) mod views_review;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenKind {
    Datasets,
    Dataset,
    DatasetEdit,
    ItemVersions,
    DatasetVersions,
    Experiments,
    CompareExperiments,
    ReviewQueue,
    Experiment,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScreenContext {
    pub project_id: String,
    pub dataset_id: Option<String>,
    pub item_id: Option<String>,
    pub experiment_id: Option<String>,
    pub query: BTreeMap<String, Vec<String>>,
}

pub fn project_path(project_id: &str, suffix: &str) -> String {
    format!("/factories/{}{}", api_transport::encode(project_id), suffix)
}

impl ScreenContext {
    pub fn first(&self, key: &str) -> Option<&str> {
        self.query
            .get(key)
            .and_then(|values| values.first())
            .map(String::as_str)
    }

    pub fn all(&self, key: &str) -> &[String] {
        self.query.get(key).map_or(&[], Vec::as_slice)
    }
}

#[derive(Clone, Copy)]
pub struct ScreenDescriptor {
    pub kind: ScreenKind,
    pub path: &'static str,
    pub child_path: Option<&'static str>,
    pub render: fn(ScreenContext) -> Element,
}

pub struct Registration {
    pub screens: [ScreenDescriptor; 9],
}

pub fn registration() -> Registration {
    Registration {
        screens: [
            ScreenDescriptor {
                kind: ScreenKind::Datasets,
                path: "/factories/:project_id/datasets",
                child_path: None,
                render: views_datasets::datasets_list,
            },
            ScreenDescriptor {
                kind: ScreenKind::Dataset,
                path: "/factories/:project_id/datasets/:dataset_id",
                child_path: Some("/factories/:project_id/datasets/:dataset_id/items/:item_id"),
                render: views_datasets::dataset_detail,
            },
            ScreenDescriptor {
                kind: ScreenKind::DatasetEdit,
                path: "/factories/:project_id/datasets/:dataset_id/edit",
                child_path: None,
                render: views_datasets::dataset_edit,
            },
            ScreenDescriptor {
                kind: ScreenKind::ItemVersions,
                path: "/factories/:project_id/datasets/:dataset_id/items/:item_id/versions",
                child_path: None,
                render: views_datasets::item_versions,
            },
            ScreenDescriptor {
                kind: ScreenKind::DatasetVersions,
                path: "/factories/:project_id/datasets/:dataset_id/versions",
                child_path: None,
                render: views_datasets::dataset_versions,
            },
            ScreenDescriptor {
                kind: ScreenKind::Experiments,
                path: "/factories/:project_id/experiments",
                child_path: None,
                render: views_experiments::experiments_list,
            },
            ScreenDescriptor {
                kind: ScreenKind::CompareExperiments,
                path: "/factories/:project_id/experiments/compare",
                child_path: None,
                render: views_experiments::compare_experiments,
            },
            ScreenDescriptor {
                kind: ScreenKind::ReviewQueue,
                path: "/factories/:project_id/experiments/review-queue",
                child_path: None,
                render: views_review::review_queue,
            },
            ScreenDescriptor {
                kind: ScreenKind::Experiment,
                path: "/factories/:project_id/experiments/:experiment_id",
                child_path: Some(
                    "/factories/:project_id/experiments/:experiment_id/items/:item_id",
                ),
                render: views_experiments::experiment_detail,
            },
        ],
    }
}

pub use url::{first, query_pairs};
pub use views_datasets::{CsvField, csv_items, initial_csv_fields};

#[component]
pub fn Screen(kind: ScreenKind, context: ScreenContext) -> Element {
    render(kind, context)
}

pub fn render(kind: ScreenKind, context: ScreenContext) -> Element {
    registration()
        .screens
        .into_iter()
        .find(|screen| screen.kind == kind)
        .map_or_else(|| rsx! {}, |screen| (screen.render)(context))
}
