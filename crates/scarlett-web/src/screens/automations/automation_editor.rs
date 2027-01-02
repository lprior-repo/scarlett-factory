use dioxus::prelude::*;

use super::api::{self, Automation};
use super::automation_form::{AutomationForm, AutomationFormValues, values_from_run};
use super::common_ui::{
    ErrorState, Loading, access_error, automations_path, navigate, request_error,
};

#[component]
pub fn AutomationNewScreen(project_id: String) -> Element {
    let params = super::common_ui::current_query();
    let source_id = params.get("from_run").map(str::to_owned);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let environment_project_id = project_id.clone();
    let source_project_id = project_id.clone();
    let environments = use_resource(move || {
        let project_id = environment_project_id.clone();
        async move { api::environments(&project_id).await }
    });
    let requested_source_id = source_id.clone();
    let source = use_resource(use_reactive!(|(source_project_id, requested_source_id)| {
        let project_id = source_project_id.clone();
        let requested_id = requested_source_id.clone();
        async move {
            let result = async {
                let Some(id) = requested_id.as_deref() else {
                    return Ok(None);
                };
                let run = api::run(&project_id, id).await?;
                let state = api::run_state(&project_id, id).await.ok();
                let settings = api::run_settings(&project_id, id).await.ok();
                Ok::<_, api::RequestError>(Some((run, state, settings)))
            }
            .await;
            (project_id, requested_id, result)
        }
    }));
    let envs = environments.read();
    let source_data = source.read();
    let current_source = source_data.as_ref().and_then(
        |(loaded_project_id, loaded_source_id, result)| {
            is_current_source(
                &project_id,
                source_id.as_deref(),
                loaded_project_id,
                loaded_source_id.as_deref(),
            )
            .then_some(result)
        },
    );
    let source_error = current_source.and_then(|result| result.as_ref().err());
    let loaded_source = current_source
        .and_then(|result| result.as_ref().ok())
        .and_then(Option::as_ref);
    let env_values = envs
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned()
        .unwrap_or_default();
    let values = loaded_source
        .map(|(run, state, settings)| {
            values_from_run(run, state.as_ref(), settings.as_ref(), &env_values)
        })
        .unwrap_or_default();
    let env_error = envs
        .as_ref()
        .and_then(|result| result.as_ref().err())
        .map(|error| {
            request_error(
                error,
                "Couldn't load environments. Refresh the page and try again.",
            )
        });
    let path = automations_path(&project_id);
    let cancel_path = path.clone();
    let waiting_source = source_id.is_some() && current_source.is_none();
    let waiting_environments = loaded_source.is_some() && envs.is_none();
    let prefill_key = source_id.clone().unwrap_or_default();
    let breadcrumb_path = path.clone();

    rsx! {
        main { class: "automations-page", "data-testid": "automation-new-screen",
            nav { aria_label: "Breadcrumb", Link { to: NavigationTarget::Internal(breadcrumb_path), "Automations" } " › New automation" }
            h1 { "New automation" }
            p { "Define a workflow that Scarlett can run on demand, on a schedule, or via the API. You can refine the graph and per-stage prompts after it's created." }
            if waiting_source {
                Loading { message: "Loading source run…".to_owned() }
            }
            if waiting_environments {
                Loading { message: "Loading environments…".to_owned() }
            }
            if source_error.is_some() {
                p { role: "alert", "The source run could not be loaded. You can still fill it out manually." }
            }
            if let Some(Err(cause)) = envs.as_ref() {
                if let Some(element) = access_error(cause) {
                    {element}
                }
            }
            if !waiting_source && !waiting_environments {
                AutomationForm {
                    project_id: project_id.clone(),
                    values,
                    reset_key: prefill_key,
                    environments: env_values,
                    environments_loading: envs.is_none(),
                    environments_error: env_error,
                    submit_label: "Create automation".to_owned(),
                    busy: busy(),
                    error: error(),
                    lock_id_and_target: false,
                    on_change: move |_| error.set(None),
                    on_cancel: move |_| navigate(cancel_path.clone()),
                    on_submit: move |values: AutomationFormValues| {
                        if busy() { return; }
                        busy.set(true);
                        error.set(None);
                        let destination = automations_path(&project_id);
                        let request_project_id = project_id.clone();
                        spawn(async move {
                            match api::create_automation(&request_project_id, &values.input()).await {
                                Ok(_) => navigate(destination),
                                Err(cause) => {
                                    error.set(Some(request_error(&cause, "Couldn't create the automation. Please try again.")));
                                    busy.set(false);
                                }
                            }
                        });
                    },
                }
            }
        }
    }
}

fn is_current_source(
    requested_project_id: &str,
    requested_source_id: Option<&str>,
    loaded_project_id: &str,
    loaded_source_id: Option<&str>,
) -> bool {
    requested_project_id == loaded_project_id && requested_source_id == loaded_source_id
}

#[cfg(test)]
mod tests {
    use super::is_current_source;

    #[test]
    fn source_prefill_only_uses_the_current_request() {
        assert!(is_current_source("factory", Some("run-a"), "factory", Some("run-a")));
        assert!(is_current_source("factory", None, "factory", None));
        assert!(!is_current_source("factory", Some("run-b"), "factory", Some("run-a")));
        assert!(!is_current_source("factory", None, "factory", Some("run-a")));
        assert!(!is_current_source("factory-b", Some("run-a"), "factory-a", Some("run-a")));
    }
}

#[component]
pub fn AutomationEditScreen(project_id: String, id: String) -> Element {
    let mut refresh = use_signal(|| 0_u32);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let automation_project_id = project_id.clone();
    let environment_project_id = project_id.clone();
    let automation_resource = use_resource(move || {
        let id = id.clone();
        let project_id = automation_project_id.clone();
        async move {
            refresh();
            api::automation(&project_id, &id).await
        }
    });
    let mut environments = use_resource(move || {
        let project_id = environment_project_id.clone();
        async move { api::environments(&project_id).await }
    });
    let current = automation_resource.read();
    let envs = environments.read();

    rsx! {
        main { class: "automations-page", "data-testid": "automation-edit-screen",
            if let Some(Err(cause)) = current.as_ref() {
                if let Some(element) = access_error(cause) {
                    {element}
                } else {
                    ErrorState {
                        title: "Automation".to_owned(),
                        message: "Couldn't load this automation. It may have been deleted.".to_owned(),
                        on_retry: move |_| *refresh.write() = refresh().wrapping_add(1),
                    }
                }
            } else if current.is_none() || envs.is_none() {
                Loading { message: "Loading automation…".to_owned() }
            } else if let (Some(Ok(automation)), Some(Ok(environments))) = (current.as_ref(), envs.as_ref()) {
                EditForm {
                    project_id: project_id.clone(),
                    automation: automation.clone(),
                    environments: environments.clone(),
                    environments_error: None,
                    busy: busy(),
                    error: error(),
                    on_busy: move |value| busy.set(value),
                    on_error: move |value| error.set(value),
                }
            } else if let Some(Err(cause)) = envs.as_ref() {
                ErrorState { title: "Environments".to_owned(), message: request_error(cause, "Couldn't load environments."), on_retry: move |_| environments.restart() }
            }
        }
    }
}

#[component]
fn EditForm(
    project_id: String,
    automation: Automation,
    environments: Vec<api::Environment>,
    environments_error: Option<String>,
    busy: bool,
    error: Option<String>,
    on_busy: EventHandler<bool>,
    on_error: EventHandler<Option<String>>,
) -> Element {
    let path = automations_path(&project_id);
    let values = AutomationFormValues::from_automation(&automation);
    let reset_key = format!("{}-{}", automation.id, automation.revision);
    let id = automation.id.clone();
    let revision = automation.revision.clone();
    let cancel_path = path.clone();
    let breadcrumb_path = path.clone();
    rsx! {
        nav { aria_label: "Breadcrumb", Link { to: NavigationTarget::Internal(breadcrumb_path), "Automations" } " › {automation.name}" }
        h1 { "Edit automation" }
        AutomationForm {
            project_id: project_id.clone(),
            values,
            reset_key,
            environments,
            environments_loading: false,
            environments_error,
            submit_label: "Save changes".to_owned(),
            busy,
            error,
            lock_id_and_target: true,
            on_change: move |_| on_error.call(None),
            on_cancel: move |_| navigate(cancel_path.clone()),
            on_submit: move |values: AutomationFormValues| {
                if busy { return; }
                on_busy.call(true);
                on_error.call(None);
                let destination = automations_path(&project_id);
                let id = id.clone();
                let revision = revision.clone();
                let request_project_id = project_id.clone();
                spawn(async move {
                    match api::replace_automation(&request_project_id, &id, &revision, &values.input()).await {
                        Ok(_) => {
                            on_busy.call(false);
                            navigate(destination);
                        }
                        Err(cause) => {
                            on_error.call(Some(request_error(&cause, "Couldn't update the automation. Please try again.")));
                            on_busy.call(false);
                        }
                    }
                });
            },
        }
    }
}
