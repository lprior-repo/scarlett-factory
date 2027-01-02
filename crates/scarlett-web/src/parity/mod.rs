pub mod s10;
pub mod s11;
pub(crate) mod s14;
pub mod s15;
pub mod s16;
pub mod s17;
pub mod s18;
pub mod s19;
pub mod s2;
pub mod s4;
pub mod s5;
pub mod s6;
pub mod s7;
pub mod s8;
pub mod s9;

use std::sync::Arc;

use dioxus::prelude::*;

use crate::api;
use crate::workflow_runs::WorkflowSegment;

use s6::sandbox::SandboxScreen;
use s6::terminal::TerminalScreen;
use s6::workspace::WorkspaceScreen;
use s6::{BrowserTerminal, HttpSandboxApi, HttpWorkspaceApi, Registration, registration};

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
    Arc<dyn Fn() -> s6::api::BoxFuture<'static, Result<Vec<api::Project>, api::ApiError>>>;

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
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Mutex;

    use dioxus::core::Mutation;
    use dioxus::history::MemoryHistory;
    use dioxus::prelude::*;

    use super::s6::api::{SandboxApi, WorkspaceApi};
    use super::s6::sandbox::{SandboxDetails, SandboxMode};
    use super::s6::terminal::{TerminalApi, TerminalEvents, TerminalSocketBox};
    use super::s6::{ClientError, Registration, Workspace, WorkspaceInfo, registration, routes};
    use super::*;
    use crate::workflow_runs::WorkflowSegment;

    fn texts(mutations: dioxus::core::Mutations) -> Vec<String> {
        mutations
            .edits
            .into_iter()
            .filter_map(|edit| match edit {
                Mutation::CreateTextNode { value, .. } | Mutation::SetText { value, .. } => {
                    Some(value)
                }
                _ => None,
            })
            .collect()
    }

    fn settle(dom: &mut VirtualDom) -> Vec<String> {
        let mut text = Vec::new();
        for _ in 0..12 {
            text.extend(texts(dom.render_immediate_to_vec()));
            dom.process_events();
        }
        text
    }

    #[derive(Default)]
    struct FakeSandbox {
        details_calls: Mutex<Vec<String>>,
    }

    impl SandboxApi for FakeSandbox {
        fn details<'a>(
            &'a self,
            run_id: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<Option<SandboxDetails>, ClientError>> {
            self.details_calls.lock().unwrap().push(run_id.to_owned());
            Box::pin(async { Ok(None) })
        }

        fn services<'a>(
            &'a self,
            _run_id: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<Vec<s6::SandboxService>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn files<'a>(
            &'a self,
            _run_id: &'a str,
            _path: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<Vec<s6::SandboxFileEntry>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn file<'a>(
            &'a self,
            _run_id: &'a str,
            _path: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<Vec<u8>, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn preview<'a>(
            &'a self,
            _run_id: &'a str,
            _port: u16,
        ) -> s6::api::BoxFuture<'a, Result<String, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn vnc<'a>(
            &'a self,
            _run_id: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<s6::VncPreview, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn access_command<'a>(
            &'a self,
            _run_id: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<String, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }
    }

    #[derive(Default)]
    struct FakeWorkspace;

    impl WorkspaceApi for FakeWorkspace {
        fn list<'a>(&'a self) -> s6::api::BoxFuture<'a, Result<Vec<Workspace>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn info<'a>(
            &'a self,
            _id: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<WorkspaceInfo, ClientError>> {
            Box::pin(async { Ok(WorkspaceInfo::default()) })
        }

        fn directory<'a>(
            &'a self,
            _id: &'a str,
            _path: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<Vec<s6::WorkspaceItem>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn read<'a>(
            &'a self,
            _id: &'a str,
            _path: &'a str,
            _encoding: Option<&'a str>,
        ) -> s6::api::BoxFuture<'a, Result<s6::WorkspaceFile, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn mkdir<'a>(
            &'a self,
            _id: &'a str,
            _path: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<(), ClientError>> {
            Box::pin(async { Ok(()) })
        }

        fn delete<'a>(
            &'a self,
            _id: &'a str,
            _path: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<(), ClientError>> {
            Box::pin(async { Ok(()) })
        }

        fn search<'a>(
            &'a self,
            _id: &'a str,
            _query: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<Vec<s6::WorkspaceSearchResult>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn search_skills<'a>(
            &'a self,
            _id: &'a str,
            _query: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<Vec<s6::SkillSearchResult>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn skills<'a>(
            &'a self,
            _id: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<s6::skills::WorkspaceSkills, ClientError>> {
            Box::pin(async { Ok(s6::skills::WorkspaceSkills::default()) })
        }

        fn skills_sh_search<'a>(
            &'a self,
            _id: &'a str,
            _query: &'a str,
            _limit: u32,
        ) -> s6::api::BoxFuture<'a, Result<s6::skills::RegistrySkills, ClientError>> {
            Box::pin(async { Ok(s6::skills::RegistrySkills::default()) })
        }

        fn skills_sh_popular<'a>(
            &'a self,
            _id: &'a str,
            _limit: u32,
            _offset: u32,
        ) -> s6::api::BoxFuture<'a, Result<s6::skills::RegistrySkills, ClientError>> {
            Box::pin(async { Ok(s6::skills::RegistrySkills::default()) })
        }

        fn skills_sh_preview<'a>(
            &'a self,
            _id: &'a str,
            _owner: &'a str,
            _repo: &'a str,
            _path: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<String, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn skills_sh_install<'a>(
            &'a self,
            _id: &'a str,
            _owner: &'a str,
            _repo: &'a str,
            _skill_name: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<s6::skills::SkillInstallResult, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn skills_sh_update<'a>(
            &'a self,
            _id: &'a str,
            _skill_name: Option<&'a str>,
        ) -> s6::api::BoxFuture<'a, Result<s6::skills::SkillUpdates, ClientError>> {
            Box::pin(async { Ok(s6::skills::SkillUpdates::default()) })
        }

        fn skills_sh_remove<'a>(
            &'a self,
            _id: &'a str,
            _skill_name: &'a str,
        ) -> s6::api::BoxFuture<'a, Result<s6::skills::SkillInstallResult, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }
    }

    #[derive(Default)]
    struct FakeTerminal {
        calls: Mutex<Vec<(String, Option<String>)>>,
    }

    impl TerminalApi for FakeTerminal {
        fn connect<'a>(
            &'a self,
            run_id: &'a str,
            project_id: Option<&'a str>,
            _events: TerminalEvents,
        ) -> s6::terminal::BoxFuture<
            'a,
            Result<TerminalSocketBox, s6::terminal::TerminalConnectError>,
        > {
            self.calls
                .lock()
                .unwrap()
                .push((run_id.to_owned(), project_id.map(str::to_owned)));
            Box::pin(async {
                Err(s6::terminal::TerminalConnectError {
                    message: "unavailable".to_owned(),
                    recoverable: false,
                })
            })
        }
    }

    struct FixtureApis {
        sandbox: Arc<FakeSandbox>,
        terminal: Arc<FakeTerminal>,
    }

    fn fixture_screens(apis: &FixtureApis) -> RunScreens {
        let sandbox = apis.sandbox.clone();
        let terminal = apis.terminal.clone();
        RunScreens {
            registration: Arc::new(move |project_id| {
                registration(
                    sandbox.clone(),
                    Arc::new(FakeWorkspace),
                    terminal.clone(),
                    Some(project_id.to_owned()),
                )
            }),
            projects: Arc::new(|| {
                Box::pin(async {
                    Ok(vec![api::Project {
                        id: "project-one".to_owned(),
                        name: "Project One".to_owned(),
                    }])
                })
            }),
        }
    }

    #[derive(Clone)]
    struct FixtureApisHolder {
        sandbox: Arc<FakeSandbox>,
        terminal: Arc<FakeTerminal>,
    }

    impl PartialEq for FixtureApisHolder {
        fn eq(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.sandbox, &other.sandbox)
                && Arc::ptr_eq(&self.terminal, &other.terminal)
        }
    }

    #[derive(Clone, PartialEq)]
    struct FixtureProps {
        apis: FixtureApisHolder,
        sandbox: bool,
    }

    thread_local! {
        static FIXTURE_HISTORY: RefCell<Option<Rc<MemoryHistory>>> = const { RefCell::new(None) };
        static FIXTURE_PROJECT: RefCell<Option<Signal<Option<String>>>> = const { RefCell::new(None) };
    }

    #[component]
    fn RunScreenFixture(props: FixtureProps) -> Element {
        let selected = use_signal(|| None::<String>);
        FIXTURE_PROJECT.with(|slot| *slot.borrow_mut() = Some(selected));
        use_context_provider(|| SelectedProject(selected));
        let fixture = FixtureApis {
            sandbox: props.apis.sandbox.clone(),
            terminal: props.apis.terminal.clone(),
        };
        use_context_provider(|| fixture_screens(&fixture));
        let history = Rc::new(MemoryHistory::with_initial_path(
            "/workflows/wf/runs/run-one/sandbox",
        ));
        FIXTURE_HISTORY.with(|slot| *slot.borrow_mut() = Some(history.clone()));
        dioxus::history::provide_history_context(history);
        let workflow_id = WorkflowSegment::try_from("wf".to_owned()).unwrap();
        let run_id = WorkflowSegment::try_from("run-one".to_owned()).unwrap();
        if props.sandbox {
            rsx! { RunSandbox { workflow_id, run_id, mode: None } }
        } else {
            rsx! { RunTerminal { workflow_id, run_id, project: None } }
        }
    }

    fn run_screen_dom(sandbox: bool) -> (VirtualDom, FixtureApisHolder) {
        let apis = FixtureApisHolder {
            sandbox: Arc::new(FakeSandbox::default()),
            terminal: Arc::new(FakeTerminal::default()),
        };
        let dom = VirtualDom::new_with_props(
            RunScreenFixture,
            FixtureProps {
                apis: apis.clone(),
                sandbox,
            },
        );
        (dom, apis)
    }

    fn change_event(value: &str) -> Rc<dioxus::html::FormData> {
        Rc::new(dioxus::html::FormData::new(TestFormData {
            value: value.to_owned(),
        }))
    }

    struct TestFormData {
        value: String,
    }

    impl dioxus::html::HasFormData for TestFormData {
        fn value(&self) -> String {
            self.value.clone()
        }

        fn valid(&self) -> bool {
            true
        }

        fn values(&self) -> Vec<(String, dioxus::html::FormValue)> {
            Vec::new()
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    impl dioxus::html::HasFileData for TestFormData {
        fn files(&self) -> Vec<dioxus::html::FileData> {
            Vec::new()
        }
    }

    fn select_project(dom: &VirtualDom, value: &str) {
        dom.handle_event(
            "onchange",
            change_event(value),
            dioxus::core::ElementId(2),
            true,
        );
    }

    #[test]
    fn choosing_a_project_mounts_the_sandbox_screen() {
        let (mut dom, apis) = run_screen_dom(true);
        dom.rebuild_in_place();
        let text = settle(&mut dom);
        assert!(
            text.iter().any(|text| text.contains("Project required")),
            "picker should be shown before selection: {text:?}"
        );
        assert!(apis.sandbox.details_calls.lock().unwrap().is_empty());
        select_project(&dom, "project-one");
        let text = settle(&mut dom);
        assert_eq!(
            apis.sandbox.details_calls.lock().unwrap().as_slice(),
            ["run-one".to_owned()]
        );
        assert!(
            text.iter().any(|text| text.contains("No sandbox")),
            "sandbox screen should mount after selection: {text:?}"
        );
    }

    #[test]
    fn choosing_a_project_mounts_the_terminal_screen() {
        let (mut dom, apis) = run_screen_dom(false);
        dom.rebuild_in_place();
        settle(&mut dom);
        assert!(apis.terminal.calls.lock().unwrap().is_empty());
        select_project(&dom, "project-one");
        settle(&mut dom);
        assert_eq!(
            apis.terminal.calls.lock().unwrap().as_slice(),
            [("run-one".to_owned(), Some("project-one".to_owned()))]
        );
    }

    #[test]
    fn sandbox_mode_urls_replace_the_mode_and_drop_it_for_terminal() {
        assert_eq!(
            routes::sandbox_path("wf one", "run/1", SandboxMode::Terminal),
            "/workflows/wf%20one/runs/run%2F1/sandbox"
        );
        assert_eq!(
            routes::sandbox_path("wf", "run", SandboxMode::Services),
            "/workflows/wf/runs/run/sandbox?mode=services"
        );
        assert_eq!(
            routes::sandbox_path("wf", "run", SandboxMode::Filesystem),
            "/workflows/wf/runs/run/sandbox?mode=filesystem"
        );
        assert_eq!(
            routes::sandbox_path("wf", "run", SandboxMode::Vnc),
            "/workflows/wf/runs/run/sandbox?mode=vnc"
        );
    }

    #[test]
    fn workspace_urls_carry_the_project_and_drop_the_file_on_workspace_switches() {
        assert_eq!(
            routes::workspace_path("factory one", None, None),
            "/factories/factory%20one/workspaces"
        );
        assert_eq!(
            routes::workspace_path("factory", Some("ws one"), None),
            "/factories/factory/workspaces/ws%20one"
        );
        assert_eq!(
            routes::workspace_path("factory", Some("ws"), Some("docs/a b.md")),
            "/factories/factory/workspaces/ws?file=docs%2Fa%20b.md"
        );
        assert_eq!(
            routes::terminal_path("wf", "run"),
            "/workflows/wf/runs/run/terminal"
        );
    }
}
