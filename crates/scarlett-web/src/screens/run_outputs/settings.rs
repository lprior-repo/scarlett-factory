use dioxus::prelude::*;

use super::client::{ApiError, Stage};
use super::model::settings::{self, Row, RowValue, SettingsModel};
use super::shell::{self, EvidenceShell, EvidenceTab, ScreenContext};

#[derive(Clone, Debug)]
struct SettingsData {
    snapshot: serde_json::Value,
}

#[component]
pub fn SettingsScreen(context: ScreenContext) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut generation = use_signal(|| 0u64);
    let mut data = use_signal(|| None::<Result<SettingsData, ApiError>>);
    let mut stage_data = use_signal(|| None::<Result<Vec<Stage>, ApiError>>);
    let mut refresh_error = use_signal(|| None::<ApiError>);
    let mut json = use_signal(|| context.first("view") == Some("json"));
    let run = context.run();
    use_effect(move || {
        let _ = revision();
        let request_generation = generation.peek().wrapping_add(1);
        *generation.write() = request_generation;
        let run = run.clone();
        spawn(async move {
            let (snapshot, stages) = futures::future::join(run.settings(), run.stages()).await;
            if *generation.peek() != request_generation {
                return;
            }
            stage_data.set(Some(stages));
            let update = {
                let current = data.peek();
                shell::apply_generation(
                    *generation.peek(),
                    request_generation,
                    &current,
                    snapshot.map(|snapshot| SettingsData { snapshot }),
                )
            };
            if let Some((next, error)) = update {
                data.set(next);
                refresh_error.set(error);
            }
        });
    });
    let loaded = data();
    let view = if json() { "json" } else { "settings" };
    rsx! {
        EvidenceShell { context: context.clone(), active: Some(EvidenceTab::Settings), stages: stage_data(),
            h1 { "Run Settings" }
            h2 { "Run settings" }
            p { "Frozen settings snapshot used by this run." }
            div { class: "run-outputs-view-toggle", aria_label: "Settings view",
                button { r#type: "button", aria_pressed: view == "settings", onclick: move |_| { json.set(false); shell::set_query("view", None, true); }, "Settings" }
                button { r#type: "button", aria_pressed: view == "json", onclick: move |_| { json.set(true); shell::set_query("view", Some("json"), true); }, "JSON" }
            }
            button { r#type: "button", onclick: move |_| shell::retry(&mut revision), "Refresh settings" }
            if let Some(error) = refresh_error() {
                shell::Notice { message: settings::error_copy(error.status).1, error: true, on_retry: Some(EventHandler::new(move |_| shell::retry(&mut revision))) }
            }
            match loaded.as_ref() {
                None => rsx! { shell::Loading { label: "Loading settings…" } },
                Some(Err(error)) => {
                    let (title, description) = settings::error_copy(error.status);
                    rsx! { shell::Failure { title: title.to_owned(), message: description, on_retry: move |_| shell::retry(&mut revision) } }
                }
                Some(Ok(SettingsData { snapshot, .. })) if view == "json" => rsx! {
                    CollapsibleFile { name: "settings.json".to_owned(), contents: settings::json_text(snapshot) }
                },
                Some(Ok(SettingsData { snapshot, .. })) => {
                    let model = SettingsModel::from_json(snapshot);
                    rsx! {
                        SettingsSection { title: "Workflow", rows: model.workflow }
                        SettingsSection { title: "Environment", rows: model.environment }
                        SettingsSection { title: "Git", rows: model.git }
                        SettingsSection { title: "Artifacts", rows: model.artifacts }
                    }
                }
            }
        }
    }
}

#[component]
fn SettingsSection(title: &'static str, rows: Vec<Row>) -> Element {
    rsx! {
        section { class: "run-outputs-settings-section",
            h2 { "{title}" }
            dl {
                for row in rows {
                    div { key: "{row.id}",
                        dt { "{row.title}" }
                        dd {
                            p { "{row.help}" }
                            RowText { value: row.value }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn RowText(value: RowValue) -> Element {
    match value {
        RowValue::Text(text) => rsx! { code { "{text}" } },
        RowValue::OptionalText(text) => rsx! {
            if let Some(text) = text { code { "{text}" } } else { "None" }
        },
        RowValue::Count(count, singular, plural) => {
            rsx! { "{settings::count_text(count, singular, plural)}" }
        }
        RowValue::Toggle(enabled) => {
            rsx! { span { role: "img", aria_label: if enabled { "On" } else { "Off" }, if enabled { "On" } else { "Off" } } }
        }
        RowValue::Goal(goal) => rsx! {
            if let Some(goal) = goal {
                if let Some(kind) = goal.kind { span { "{kind}" } }
                code { "{goal.value}" }
            } else { "None" }
        },
        RowValue::Author(author) => rsx! { "{settings::author_text(author.as_ref())}" },
        RowValue::Scm(scm) => rsx! {
            if let Some(scm) = scm {
                span { "{scm.provider}" }
                if let Some(repository) = scm.repository { code { "{repository}" } }
            } else { "None" }
        },
        RowValue::PullRequest(pr) => rsx! {
            if let Some(pr) = pr {
                span { if pr.enabled { "On" } else { "Off" } }
                if pr.draft { span { "draft" } }
                if pr.auto_merge { span { "auto-merge" } }
                if let Some(strategy) = pr.merge_strategy { code { "{strategy}" } }
            } else { "None" }
        },
        RowValue::Globs(globs) => rsx! {
            if globs.is_empty() { "None" } else { for glob in globs { code { key: "{glob}", "{glob}" } } }
        },
    }
}

#[component]
fn CollapsibleFile(name: String, contents: String) -> Element {
    let mut expanded = use_signal(|| true);
    rsx! {
        section { class: "run-outputs-collapsible-file",
            button { r#type: "button", aria_expanded: expanded(), onclick: move |_| expanded.toggle(), "{name}" }
            if expanded() { pre { "{contents}" } }
        }
    }
}
