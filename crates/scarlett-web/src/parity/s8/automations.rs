use dioxus::prelude::*;

use super::api::{self, Automation};
use super::common_ui::{self, ConfirmDialog, ErrorState, Loading, Toast, access_error, automations_path, automation_path, navigate, replace_query, request_error};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TriggerFilter {
    #[default]
    All,
    Manual,
    Scheduled,
}

impl TriggerFilter {
    fn from_query(value: &str) -> Self {
        match value {
            "manual" => Self::Manual,
            "scheduled" => Self::Scheduled,
            _ => Self::All,
        }
    }

    fn matches(self, automation: &Automation) -> bool {
        match self {
            Self::All => true,
            Self::Manual => automation.schedules().next().is_none(),
            Self::Scheduled => automation.schedules().next().is_some(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PendingAction {
    automation: Automation,
    kind: ActionKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActionKind {
    Run,
    Delete,
}

pub fn filtered_automations<'a>(automations: &'a [Automation], query: &str, trigger: &str) -> Vec<&'a Automation> {
    let filter = TriggerFilter::from_query(trigger);
    automations.iter().filter(|automation| automation.matches(query) && filter.matches(automation)).collect()
}

#[component]
pub fn AutomationsScreen(project_id: String) -> Element {
    let query_params = common_ui::current_query();
    let search = query_params.value("q");
    let trigger = query_params.value("trigger");
    let mut refresh = use_signal(|| 0u32);
    let mut toast = use_signal(|| None::<(String, bool)>);
    let mut pending = use_signal(|| None::<PendingAction>);
    let mut action_error = use_signal(|| None::<String>);
    let mut running = use_signal(|| None::<String>);
    let automations = use_resource(move || async move {
        refresh();
        api::automations().await
    });
    let current_path = automations_path(&project_id);
    let loaded = automations.read();

    rsx! {
        main { class: "s8-page", "data-testid": "automations-screen",
            div { class: "s8-page-header",
                h1 { "Automations" }
                a { class: "s8-primary", href: "{current_path}/new", "New automation" }
            }
            if let Some(error) = automations.read().as_ref().and_then(|result| result.as_ref().err()) {
                if let Some(element) = access_error(error) {
                    {element}
                } else {
                    ErrorState { title: "Could not load automations".to_owned(), message: request_error(error, "Try again."),                     on_retry: move |_| *refresh.write() = refresh().wrapping_add(1) }
                }
            } else if loaded.is_none() {
                Loading { message: "Loading automations…".to_owned() }
            } else {
                AutomationList {
                    project_id: project_id.clone(),
                    automations: loaded.as_ref().and_then(|result| result.as_ref().ok()).cloned().unwrap_or_default(),
                    query: search,
                    trigger,
                    pending: pending(),
                    action_error: action_error(),
                    running: running(),
                    on_action: move |action| pending.set(Some(action)),
                    on_clear_error: move |_| action_error.set(None),
                    on_run: move |automation: Automation| {
                        let id = automation.id.clone();
                        running.set(Some(id.clone()));
                        action_error.set(None);
                        spawn(async move {
                            match api::create_automation_run(&id).await {
                                Ok(run_id) => navigate(common_ui::run_path(&run_id)),
                                Err(error) => action_error.set(Some(request_error(&error, "Could not start the run."))),
                            }
                            running.set(None);
                            pending.set(None);
                        });
                    },
                    on_delete: move |automation: Automation| {
                        let id = automation.id.clone();
                        let revision = automation.revision.clone();
                        spawn(async move {
                            match api::delete_automation(&id, &revision).await {
                                Ok(()) => { toast.set(Some(("Automation deleted.".to_owned(), false))); *refresh.write() = refresh().wrapping_add(1); }
                                Err(error) => action_error.set(Some(request_error(&error, "Could not delete the automation."))),
                            }
                            pending.set(None);
                        });
                    },
                    on_cancel: move |_| pending.set(None),
                }
            }
            if let Some((message, error)) = toast() {
                Toast { message, error, on_dismiss: move |_| toast.set(None) }
            }
        }
    }
}

#[component]
fn AutomationList(
    project_id: String,
    automations: Vec<Automation>,
    query: String,
    trigger: String,
    pending: Option<PendingAction>,
    action_error: Option<String>,
    running: Option<String>,
    on_action: EventHandler<PendingAction>,
    on_clear_error: EventHandler<()>,
    on_run: EventHandler<Automation>,
    on_delete: EventHandler<Automation>,
    on_cancel: EventHandler<()>,
) -> Element {
    let current_path = automations_path(&project_id);
    let search_path = current_path.clone();
    let filter_path = current_path.clone();
    let search_trigger = trigger.clone();
    let filter_query = query.clone();
    let filtered = filtered_automations(&automations, &query, &trigger);
    rsx! {
        section {
            form { class: "s8-filters", onsubmit: |event| event.prevent_default(),
                label { r#for: "automation-search", "Search" }
                input { id: "automation-search", r#type: "search", value: "{query}",
                    placeholder: "Search name, workflow, repository, or source…",
                    oninput: move |event| replace_query(search_path.clone(), &common_ui::current_query(), &[("q", Some(event.value())), ("trigger", Some(search_trigger.clone()))]) }
                label { r#for: "automation-trigger-filter", "Trigger" }
                select { id: "automation-trigger-filter", value: "{trigger}",
                    onchange: move |event| replace_query(filter_path.clone(), &common_ui::current_query(), &[("q", Some(filter_query.clone())), ("trigger", Some(event.value()))]),
                    option { value: "", "All triggers" }
                    option { value: "manual", "Manual / API" }
                    option { value: "scheduled", "Scheduled" }
                }
            }
            if let Some(error) = action_error {
                div { role: "alert", span { "{error}" } button { r#type: "button", onclick: move |_| on_clear_error.call(()), "Dismiss" } }
            }
            if automations.is_empty() {
                div { class: "s8-empty", h2 { "No automations yet" }
                    p { "Create an automation to run a workflow against a Git repository." }
                    a { href: "{current_path}/new", "Create automation" } }
            } else if filtered.is_empty() {
                p { class: "s8-empty", "No automations match these filters." }
            } else {
                table { class: "s8-table",
                    thead { tr { th { "Name" } th { "Workflow" } th { "Target" } th { "Environment" } th { "Triggers" } th { "Actions" } } }
                    tbody {
                        for automation in filtered {
                            AutomationRow { key: "{automation.id}", project_id: project_id.clone(), automation: automation.clone(),
                                busy: running.as_deref() == Some(automation.id.as_str()), on_action }
                        }
                    }
                }
            }
        }
        if let Some(action) = pending {
            ConfirmDialog {
                title: (if action.kind == ActionKind::Run { "Run automation?" } else { "Delete automation?" }).to_owned(),
                description: if action.kind == ActionKind::Run {
                    format!("Start {} now? This creates a new workflow run.", action.automation.name)
                } else { format!("Permanently delete {}? This cannot be undone.", action.automation.name) },
                confirm_label: (if action.kind == ActionKind::Run { "Run" } else { "Delete" }).to_owned(),
                pending_label: (if action.kind == ActionKind::Run { "Starting…" } else { "Deleting…" }).to_owned(),
                pending: running.is_some(),
                on_confirm: move |_| match action.kind {
                    ActionKind::Run => on_run.call(action.automation.clone()),
                    ActionKind::Delete => on_delete.call(action.automation.clone()),
                },
                on_cancel,
            }
        }
    }
}

#[component]
fn AutomationRow(project_id: String, automation: Automation, busy: bool, on_action: EventHandler<PendingAction>) -> Element {
    let id = automation.id.clone();
    let run_automation = automation.clone();
    let delete_automation = automation.clone();
    let run_disabled = if automation.environment_id.is_none() {
        Some("Select an environment before running this automation")
    } else if !automation.api_enabled() { Some("Enable the API trigger to run it") } else { None };
    rsx! {
        tr {
            td { a { href: "{automation_path(&project_id, &id)}", "{automation.name}" } }
            td { "{automation.workflow}" }
            td { "{automation.repository()}" }
            td { "{automation.environment_id.as_deref().unwrap_or(\"Not configured\")}" }
            td { span { if automation.api_enabled() { "API" } else { "API disabled" } }
                for schedule in automation.schedules() {
                    span { " {schedule.schedule().map(|(_, _, expression)| expression).unwrap_or_default()}" }
                } }
            td { class: "s8-row-actions",
                button { r#type: "button", disabled: busy || run_disabled.is_some(), title: run_disabled.unwrap_or("Run automation"),
                    onclick: move |_| on_action.call(PendingAction { automation: run_automation.clone(), kind: ActionKind::Run }),
                    if busy { "Starting…" } else { "Run" } }
                a { href: "{automation_path(&project_id, &id)}/edit", "Edit" }
                button { r#type: "button", disabled: busy,
                    onclick: move |_| on_action.call(PendingAction { automation: delete_automation.clone(), kind: ActionKind::Delete }), "Delete" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filters_search_and_active_triggers() {
        let automations: Vec<Automation> = vec![
            serde_json::from_value(json!({"id":"one","revision":"1","name":"Fix Build","target":{"kind":"git","repo":"acme/one","branch":"main"},"workflow":"patch","triggers":[{"id":"api","type":"api","enabled":true}]})).unwrap(),
            serde_json::from_value(json!({"id":"two","revision":"1","name":"Audit","target":{"kind":"git","repo":"acme/two","branch":"main"},"workflow":"audit","triggers":[{"id":"cron","type":"schedule","enabled":true,"expression":"0 9 * * *"}]})).unwrap(),
        ];
        assert_eq!(filtered_automations(&automations, "fix", "").len(), 1);
        assert_eq!(filtered_automations(&automations, "", "manual")[0].id, "one");
        assert_eq!(filtered_automations(&automations, "", "scheduled")[0].id, "two");
        assert_eq!(TriggerFilter::from_query("unknown"), TriggerFilter::All);
    }
}
