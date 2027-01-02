pub mod configuration;
pub mod insights;
pub(crate) mod agent_editor;
pub mod scorers;
pub mod evaluations;
pub mod tools;
pub mod knowledge_graph;
pub mod agent_builder;
pub mod installation;
pub mod runs;
pub mod run_outputs;
pub mod workspaces;
pub mod workflows;
pub mod automations;
pub mod administration;

use std::sync::Arc;

use dioxus::prelude::*;

use crate::api;
use crate::workflow_runs::WorkflowSegment;

use workspaces::sandbox::SandboxScreen;
use workspaces::terminal::TerminalScreen;
use workspaces::workspace::WorkspaceScreen;
use workspaces::{BrowserTerminal, HttpSandboxApi, HttpWorkspaceApi, Registration, registration};

#[derive(Clone, Copy)]
pub(crate) struct SelectedProject(pub Signal<Option<String>>);

impl SelectedProject {
    pub(crate) fn current() -> Option<String> {
        try_consume_context::<Self>().and_then(Self::get)
    }

    pub(crate) fn get(self) -> Option<String> {
        self.0.read().clone()
    }

    pub(crate) fn choose(mut self, project_id: Option<String>) {
        if self.0.peek().as_ref() != project_id.as_ref() {
            self.0.set(project_id);
        }
    }
}

type RegistrationFactory = Arc<dyn Fn(&str) -> Registration>;
type ProjectLoader =
    Arc<dyn Fn() -> workspaces::api::BoxFuture<'static, Result<Vec<api::Project>, api::ApiError>>>;

#[derive(Clone)]
pub(crate) struct RunScreens {
    registration: RegistrationFactory,
    projects: ProjectLoader,
}

impl PartialEq for RunScreens {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.registration, &other.registration)
            && Arc::ptr_eq(&self.projects, &other.projects)
    }
}

impl RunScreens {
    pub(crate) fn production() -> Self {
        Self {
            registration: Arc::new(production_registration),
            projects: Arc::new(|| Box::pin(api::projects())),
        }
    }

    fn registration(&self, project_id: &str) -> Registration {
        (self.registration)(project_id)
    }
}

fn production_registration(project_id: &str) -> Registration {
    registration(
        Arc::new(HttpSandboxApi::new(project_id)),
        Arc::new(HttpWorkspaceApi::new(project_id)),
        Arc::new(BrowserTerminal),
        Some(project_id.to_owned()),
    )
}

#[component]
pub(crate) fn RunSandbox(
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    mode: Option<String>,
) -> Element {
    let selected_project = use_context::<SelectedProject>();
    rsx! {
        RunSandboxPage {
            workflow_id,
            run_id,
            mode,
            project_id: selected_project.get(),
        }
    }
}

#[component]
pub(crate) fn ProjectRunSandbox(
    project_id: String,
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    mode: Option<String>,
) -> Element {
    rsx! {
        RunSandboxPage {
            workflow_id,
            run_id,
            mode,
            project_id: Some(project_id),
        }
    }
}

#[component]
fn RunSandboxPage(
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    mode: Option<String>,
    project_id: Option<String>,
) -> Element {
    let screens = use_context::<RunScreens>();
    let workflow = workflow_id.as_str().to_owned();
    let run = run_id.as_str().to_owned();
    rsx! {
        main { class: "workflow-history",
            RunNav { workflow_id, run_id, project_id: project_id.clone() }
            h1 { "Run sandbox" }
            dl { class: "workflow-run-meta",
                dt { "Workflow" }
                dd { "{workflow}" }
                dt { "Run ID" }
                dd { "{run}" }
            }
            ProjectRequired { project_id: project_id.clone() }
            if let Some(project_id) = project_id {
                SandboxScreen {
                    key: "{project_id}/{workflow}/{run}",
                    registration: screens.registration(&project_id),
                    project_id: Some(project_id),
                    workflow_id: workflow,
                    run_id: run,
                    mode,
                }
            }
        }
    }
}

#[component]
pub(crate) fn RunTerminal(
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    project: Option<String>,
) -> Element {
    rsx! {
        RunTerminalPage {
            workflow_id,
            run_id,
            project,
            chromeless: false,
        }
    }
}

#[component]
pub(crate) fn RunTerminalFull(
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    project: Option<String>,
) -> Element {
    rsx! {
        RunTerminalPage {
            workflow_id,
            run_id,
            project,
            chromeless: true,
        }
    }
}

#[component]
pub(crate) fn ProjectRunTerminal(
    project_id: String,
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    chromeless: bool,
) -> Element {
    rsx! {
        RunTerminalContent {
            workflow_id,
            run_id,
            project_id: Some(project_id),
            chromeless,
        }
    }
}

#[component]
fn RunTerminalPage(
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    project: Option<String>,
    chromeless: bool,
) -> Element {
    let selected_project = use_context::<SelectedProject>();
    let reactive_project = project.clone();
    use_effect(use_reactive!(|reactive_project| {
        if reactive_project.is_some() {
            selected_project.choose(reactive_project.clone());
        }
    }));
    rsx! {
        RunTerminalContent {
            workflow_id,
            run_id,
            project_id: project.or_else(|| selected_project.get()),
            chromeless,
        }
    }
}

#[component]
fn RunTerminalContent(
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    project_id: Option<String>,
    chromeless: bool,
) -> Element {
    let screens = use_context::<RunScreens>();
    let workflow = workflow_id.as_str().to_owned();
    let run = run_id.as_str().to_owned();
    if chromeless {
        return rsx! {
            ProjectRequired { project_id: project_id.clone() }
            if let Some(project_id) = project_id {
                TerminalScreen {
                    key: "{project_id}/{workflow}/{run}",
                    registration: screens.registration(&project_id),
                    project_id: Some(project_id),
                    run_id: run,
                    workflow_id: Some(workflow),
                    leading: None,
                    chromeless: true,
                }
            }
        };
    }
    rsx! {
        main { class: "workflow-history",
            RunNav { workflow_id, run_id, project_id: project_id.clone() }
            h1 { "Run terminal" }
            ProjectRequired { project_id: project_id.clone() }
            if let Some(project_id) = project_id {
                TerminalScreen {
                    key: "{project_id}/{workflow}/{run}",
                    registration: screens.registration(&project_id),
                    project_id: Some(project_id),
                    run_id: run,
                    workflow_id: Some(workflow),
                    leading: None,
                    chromeless: false,
                }
            }
        }
    }
}

#[component]
fn ProjectRequired(project_id: Option<String>) -> Element {
    let screens = use_context::<RunScreens>();
    let selected_project = use_context::<SelectedProject>();
    let mut choice = use_signal(String::new);
    if project_id.is_some() {
        return rsx! {};
    }
    let projects = screens.projects.clone();
    let entries = use_resource(move || {
        let projects = projects.clone();
        async move { projects().await }
    });
    rsx! {
        section { class: "rounded border border-line bg-panel p-4", aria_labelledby: "project-required-heading",
            h2 { id: "project-required-heading", "Project required" }
            p { role: "status", "Choose a Factory project before opening this run screen. Project-scoped requests always send X-Scarlett-Project; there is no default project fallback." }
            label { r#for: "run-project-picker", "Browse Factory project" }
            select { id: "run-project-picker", value: "{choice}",
                onchange: move |event| {
                    let value = event.value();
                    choice.set(value.clone());
                    selected_project.choose((!value.is_empty()).then_some(value));
                },
                option { value: "", "Choose a project" }
                if let Some(Ok(entries)) = &*entries.read() {
                    for entry in entries {
                        option { key: "{entry.id}", value: "{entry.id}", "{entry.name}" }
                    }
                }
            }
            match &*entries.read() {
                None => rsx! { p { role: "status", "Loading projects…" } },
                Some(Err(_)) => rsx! { crate::ErrorNotice { message: "Could not load Factory projects. You can still choose a project after they load.".to_owned() } },
                Some(Ok(entries)) if entries.is_empty() => rsx! { p { "No Factory projects are available." } },
                _ => rsx! {},
            }
        }
    }
}

#[component]
fn RunNav(
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    project_id: Option<String>,
) -> Element {
    let details = match &project_id {
        Some(project_id) => crate::Route::FactoryWorkflowRun {
            project_id: project_id.clone(),
            workflow_id: workflow_id.clone(),
            run_id: run_id.clone(),
        },
        None => crate::Route::WorkflowRun {
            workflow_id: workflow_id.clone(),
            run_id: run_id.clone(),
        },
    };
    let sandbox = crate::Route::RunSandbox {
        workflow_id: workflow_id.clone(),
        run_id: run_id.clone(),
        mode: None,
    };
    let terminal = crate::Route::RunTerminal {
        workflow_id,
        run_id,
        project: project_id.clone(),
    };
    let scope = |route: crate::Route| match project_id.as_deref() {
        Some(project_id) => route.in_project(project_id),
        None => route,
    };
    rsx! {
        nav { aria_label: "Run screens", class: "flex flex-wrap gap-3",
            Link { to: scope(details), "Run details" }
            Link { to: scope(sandbox), "Sandbox" }
            Link { to: scope(terminal), "Terminal" }
            if let Some(project_id) = project_id {
                Link { to: crate::Route::RunWorkspaces { project_id, file: None }, "Run workspaces" }
            }
        }
    }
}

#[component]
pub(crate) fn RunWorkspaces(project_id: String, file: Option<String>) -> Element {
    rsx! {
        WorkspaceRouteShell {
            project_id,
            workspace_id: None,
            file,
        }
    }
}

#[component]
pub(crate) fn RunWorkspace(
    project_id: String,
    workspace_id: String,
    file: Option<String>,
) -> Element {
    rsx! {
        WorkspaceRouteShell {
            project_id,
            workspace_id: Some(workspace_id),
            file,
        }
    }
}

#[component]
fn WorkspaceRouteShell(
    project_id: String,
    workspace_id: Option<String>,
    file: Option<String>,
) -> Element {
    let screens = use_context::<RunScreens>();
    let selected_project = use_context::<SelectedProject>();
    let reactive_project = project_id.clone();
    use_effect(use_reactive!(|reactive_project| {
        selected_project.choose(Some(reactive_project.clone()));
    }));
    let active_project = project_id.clone();
    let project = use_resource(use_reactive!(|active_project| async move {
        api::project(&active_project).await
    }));
    rsx! {
        main { class: "workflow-history",
            nav { aria_label: "Workspace screens", class: "flex flex-wrap gap-3",
                Link { to: crate::Route::FactoryHome { project_id: project_id.clone() }, "Back to factory" }
                Link { to: crate::Route::RunWorkspaces { project_id: project_id.clone(), file: None }, "Workspaces" }
            }
            h1 { "Workspaces" }
            match &*project.read() {
                Some(Ok(project)) => rsx! { p { class: "muted", "Factory: {project.name}" } },
                Some(Err(error)) => rsx! { crate::ErrorNotice { message: error.to_string() } },
                None => rsx! { p { role: "status", "Loading factory…" } },
            }
            WorkspaceScreen {
                key: "{project_id}/{workspace_id:?}/{file:?}",
                registration: screens.registration(&project_id),
                project_id,
                workspace_id,
                file,
            }
        }
    }
}

#[cfg(test)]
mod test_router;
