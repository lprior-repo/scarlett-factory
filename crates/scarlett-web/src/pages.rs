use dioxus::prelude::*;

use crate::{
    api, attention, audit,
    board::BoardScreen,
    board_settings, card_page, create_board,
    features::{self, Availability, Feature},
    fleet, intake, knowledge, overview, screens,
    screens::administration::{S9Page, ScreenKind},
    routes::{Route, config_route, raw_query, return_to_route, skills_route},
    rule_decisions, schedules, sessions, settings,
    shell::{ErrorNotice, FactoryShell, Redirect},
    stored_agents, ui,
};

fn insight_params(query: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut sql = None;
    let mut name = None;
    let mut saved_query = None;
    for (key, value) in query.split('&').filter_map(|part| part.split_once('=')) {
        match key {
            "sql" => sql = Some(value.to_owned()),
            "name" => name = Some(value.to_owned()),
            "query" => saved_query = Some(value.to_owned()),
            _ => {}
        }
    }
    (sql, name, saved_query)
}

fn parity_context(
    project_id: String,
    run_id: Option<String>,
    tab: Option<String>,
    stage_id: Option<String>,
    query: &str,
) -> screens::runs::ScreenContext {
    let mut values = std::collections::BTreeMap::<String, Vec<String>>::new();
    for (key, value) in query.split('&').filter_map(|part| part.split_once('=')) {
        values
            .entry(key.to_owned())
            .or_default()
            .push(value.to_owned());
    }
    screens::runs::ScreenContext {
        project_id,
        run_id,
        tab,
        stage_id,
        query: values,
        api: screens::runs::client::Api::http(),
    }
}

#[component]
pub(crate) fn ParityRuns(project_id: String, query: String) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::RunsList,
        parity_context(project_id, None, None, None, &query),
    )
}

#[component]
pub(crate) fn ParityRun(project_id: String, run_id: String, query: String) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::RunOverview,
        parity_context(project_id, Some(run_id), None, None, &query),
    )
}

#[component]
pub(crate) fn ParityRunStages(project_id: String, run_id: String, query: String) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::RunStages,
        parity_context(project_id, Some(run_id), None, None, &query),
    )
}

#[component]
pub(crate) fn ParityRunStage(
    project_id: String,
    run_id: String,
    stage_id: String,
    query: String,
) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::RunStages,
        parity_context(project_id, Some(run_id), None, Some(stage_id), &query),
    )
}

#[component]
pub(crate) fn ParityRunChildren(project_id: String, run_id: String, query: String) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::RunChildren,
        parity_context(project_id, Some(run_id), None, None, &query),
    )
}

#[component]
pub(crate) fn ParityRunUsage(project_id: String, run_id: String, query: String) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::RunUsage,
        parity_context(project_id, Some(run_id), None, None, &query),
    )
}

#[component]
pub(crate) fn ParityPreviewRuns(project_id: String, query: String) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::PreviewRunsList,
        parity_context(project_id, None, None, None, &query),
    )
}

#[component]
pub(crate) fn ParityPreviewRun(
    project_id: String,
    run_id: String,
    tab: String,
    query: String,
) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::PreviewRun,
        parity_context(project_id, Some(run_id), Some(tab), None, &query),
    )
}

#[component]
pub(crate) fn ParityPreviewStep(
    project_id: String,
    run_id: String,
    step_id: String,
    query: String,
) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::PreviewRun,
        parity_context(
            project_id,
            Some(run_id),
            Some("steps".to_owned()),
            Some(step_id),
            &query,
        ),
    )
}

#[component]
pub(crate) fn ParityRunPair(project_id: String, run_id: String, query: String) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::RunPair,
        parity_context(project_id, Some(run_id), None, None, &query),
    )
}

mod live_ask;
pub(crate) mod live_chats;
mod live_home;
mod live_start;

#[component]
pub(crate) fn FactoryHomePage(project_id: String) -> Element {
    let child = rsx! { live_home::Home { project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "home".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn Start(project_id: String, workflow_id: Option<String>) -> Element {
    let child = rsx! { live_start::Start { key: "{project_id}:{workflow_id:?}", project_id: project_id.clone(), workflow_id } };
    rsx! { FactoryShell { project_id, active: "start".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn StartPrototype(project_id: String) -> Element {
    let child = rsx! { live_start::StartPrototype { project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "start".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn Chats(project_id: String) -> Element {
    let child = rsx! { live_chats::Chat { project_id: project_id.clone(), chat_id: None, entry: None } };
    rsx! { FactoryShell { project_id, active: "chats".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn ChatsNew(project_id: String) -> Element {
    let child = rsx! { live_chats::Chat { project_id: project_id.clone(), chat_id: None, entry: None } };
    rsx! { FactoryShell { project_id, active: "chats".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn ChatsDetail(project_id: String, chat_id: String) -> Element {
    let child = rsx! { live_chats::Chat { project_id: project_id.clone(), chat_id: Some(chat_id), entry: None } };
    rsx! { FactoryShell { project_id, active: "chats".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn AskRunApi(project_id: String, run_id: Option<String>) -> Element {
    let child = rsx! { live_ask::Ask { project_id: project_id.clone(), run_id } };
    rsx! { FactoryShell { project_id, active: "ask".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn RunDetail(project_id: String, run_id: String, query: String) -> Element {
    screens::runs::render(
        screens::runs::ScreenKind::RunOverview,
        parity_context(project_id, Some(run_id), None, None, &query),
    )
}

#[component]
pub(crate) fn RunReport(project_id: String, run_id: String) -> Element {
    let child = rsx! { screens::runs::report::RunReportScreen { project: project_id.clone(), run_id } };
    rsx! { FactoryShell { project_id, active: "runs".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn RunAskRunApi(project_id: String, run_id: String, query: String) -> Element {
    let _ = query;
    let child = rsx! { live_ask::Ask { project_id: project_id.clone(), run_id: Some(run_id) } };
    rsx! { FactoryShell { project_id, active: "ask".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn Workflows(
    source: Option<String>,
    workflow_id: Option<crate::workflow_runs::WorkflowSegment>,
) -> Element {
    rsx! { crate::workflow_runs::ProjectWorkflows { children: rsx! { crate::workflow_runs::Workflows { source, workflow_id } } } }
}

#[component]
pub(crate) fn WorkflowDefinition(workflow_id: crate::workflow_runs::WorkflowSegment) -> Element {
    rsx! { crate::workflow_runs::ProjectWorkflows { children: rsx! { crate::workflow_runs::WorkflowDefinition { workflow_id } } } }
}

#[component]
pub(crate) fn WorkflowRuns(
    workflow_id: crate::workflow_runs::WorkflowSegment,
    page: Option<u32>,
) -> Element {
    rsx! { crate::workflow_runs::ProjectWorkflows { children: rsx! { crate::workflow_runs::WorkflowRuns { workflow_id, page } } } }
}

#[component]
pub(crate) fn WorkflowRun(
    workflow_id: crate::workflow_runs::WorkflowSegment,
    run_id: crate::workflow_runs::WorkflowSegment,
) -> Element {
    rsx! { crate::workflow_runs::ProjectWorkflows { children: rsx! { crate::workflow_runs::WorkflowRun { workflow_id, run_id } } } }
}

#[component]
pub(crate) fn RunApiWorkflowDefinition(name: crate::workflow_runs::WorkflowSegment) -> Element {
    rsx! { crate::workflow_runs::ProjectWorkflows { children: rsx! {
        for (key, workflow_id) in [(name.as_str().to_owned(), name.as_str().to_owned())] {
            screens::workflows::RunApiWorkflowDetail { key: "{key}", workflow_id }
        }
    } } }
}

#[component]
pub(crate) fn AgentApiWorkflowDefinition(
    id: crate::workflow_runs::WorkflowSegment,
    tab: Option<String>,
    run_id: Option<crate::workflow_runs::WorkflowSegment>,
) -> Element {
    let key = format!("{id}/{run_id:?}/{tab:?}");
    let workflow_id = id.as_str().to_owned();
    let run_id = run_id.map(|id| id.as_str().to_owned());
    rsx! { crate::workflow_runs::ProjectWorkflows { children: rsx! {
        for (key, workflow_id, run_id, tab) in [(key, workflow_id, run_id, tab)] {
            screens::workflows::AgentApiWorkflow { key: "{key}", workflow_id, run_id, active_tab: tab }
        }
    } } }
}

#[component]
pub(crate) fn ObservabilityTraces(filters: screens::workflows::ObservabilityFilters) -> Element {
    rsx! { crate::workflow_runs::ProjectWorkflows { children: rsx! { screens::workflows::ObservabilityTraces { filters } } } }
}

#[component]
pub(crate) fn ObservabilityTrace(
    trace_id: crate::workflow_runs::WorkflowSegment,
    filters: screens::workflows::ObservabilityFilters,
) -> Element {
    rsx! { crate::workflow_runs::ProjectWorkflows { children: rsx! { screens::workflows::ObservabilityTrace { trace_id: trace_id.as_str().to_owned(), filters } } } }
}

#[component]
pub(crate) fn StoredAgents() -> Element {
    rsx! { stored_agents::StoredAgents {} }
}

fn s17_context(project_id: &str) -> crate::screens::tools::ScreenContext {
    use crate::screens::tools::{Capabilities, Navigation, ScreenContext, StudioClient};
    let navigator = use_navigator();
    let local = web_sys::window()
        .and_then(|window| window.location().hostname().ok())
        .is_some_and(|host| host == "localhost" || host == "127.0.0.1" || host == "::1");
    let capabilities = crate::screens::tools::Capabilities {
        can_execute_tools: local,
        can_edit_mcp: local,
        tool_provider_admin: local,
    };
    let base = format!(
        "/factories/{}",
        crate::screens::tools::encode_segment(project_id)
    );
    let navigation = Navigation::new(move |path: &str, replace: bool| {
        if replace {
            let _ = navigator.replace(path.to_owned());
        } else {
            let _ = navigator.push(path.to_owned());
        }
    });
    ScreenContext::new(
        StudioClient::http().with_project_id(project_id.to_owned()),
        navigation,
        base,
        capabilities,
    )
}

#[component]
pub(crate) fn Tools(project_id: String, tool: Option<String>) -> Element {
    let context = s17_context(&project_id);
    let child = rsx! {
        crate::screens::tools::ToolsScreen { key: "{project_id}/{tool:?}", context, tool }
    };
    rsx! { FactoryShell { project_id, active: "tools".to_string(), child } }
}

#[component]
pub(crate) fn Processors(project_id: String) -> Element {
    let context = s17_context(&project_id);
    let child = rsx! {
        crate::screens::tools::ProcessorsScreen { key: "{project_id}", context }
    };
    rsx! { FactoryShell { project_id, active: "processors".to_string(), child } }
}

#[component]
pub(crate) fn Processor(project_id: String, processor_id: String) -> Element {
    let context = s17_context(&project_id);
    let child = rsx! {
        crate::screens::tools::ProcessorScreen { key: "{project_id}:{processor_id}", context, processor_id }
    };
    rsx! { FactoryShell { project_id, active: "processors".to_string(), child } }
}

#[component]
pub(crate) fn McpServers(project_id: String) -> Element {
    let context = s17_context(&project_id);
    let child = rsx! {
        crate::screens::tools::McpsScreen { key: "{project_id}", context }
    };
    rsx! { FactoryShell { project_id, active: "mcps".to_string(), child } }
}

#[component]
pub(crate) fn McpServer(
    project_id: String,
    server_id: String,
    tool: Option<String>,
    task: Option<String>,
    event: Option<String>,
    status: Option<String>,
    surface: Option<String>,
    client: Option<String>,
) -> Element {
    let context = s17_context(&project_id);
    let key = format!(
        "{project_id}:{server_id}/{tool:?}/{task:?}/{event:?}/{status:?}/{surface:?}/{client:?}"
    );
    let child = rsx! {
        crate::screens::tools::McpServerScreen { key: "{key}", context, server_id, tool, task, event, status, surface, client }
    };
    rsx! { FactoryShell { project_id, active: "mcps".to_string(), child } }
}

#[component]
pub(crate) fn Integrations(project_id: String) -> Element {
    let context = s17_context(&project_id);
    let child = rsx! {
        crate::screens::tools::IntegrationsScreen { key: "{project_id}", context }
    };
    rsx! { FactoryShell { project_id, active: "integrations".to_string(), child } }
}

#[component]
pub(crate) fn Home() -> Element {
    let projects = use_resource(api::projects);
    match &*projects.read() {
        Some(Ok(list)) => match list.first() {
            Some(project) => {
                rsx! { Redirect { to: Route::FactoryHome { project_id: project.id.clone() } } }
            }
            None => rsx! { Redirect { to: Route::Onboarding {} } },
        },
        Some(Err(error)) => rsx! { { ui::problem_notice(error) } },
        None => rsx! { p { role: "status", "Loading factories…" } },
    }
}

#[component]
pub(crate) fn GlobalSettings(section: String) -> Element {
    let projects = use_resource(api::projects);
    match &*projects.read() {
        Some(Ok(list)) if list.is_empty() => rsx! {
            Redirect { to: Route::Onboarding {} }
        },
        Some(Ok(list)) if list.len() == 1 => rsx! {
            Redirect { to: Route::Settings {
                project_id: list[0].id.clone(),
                section: section.clone(),
            } }
        },
        Some(Ok(list)) => rsx! {
            main { class: "factory-picker", "data-testid": "factory-picker",
                p { class: "picker-kicker", "Scarlett · Settings" }
                h1 { "Choose a factory" }
                p { class: "muted", "Select the workspace you want to configure." }
                ul { class: "factory-picker-list",
                    for project in list.iter() {
                        li { key: "{project.id}", "data-project-id": "{project.id}",
                            Link {
                                to: Route::Settings {
                                    project_id: project.id.clone(),
                                    section: section.clone(),
                                },
                                class: "factory-picker-item",
                                "{project.name}"
                            }
                        }
                    }
                }
            }
        },
        Some(Err(error)) => rsx! { { ui::problem_notice(error) } },
        None => rsx! { p { role: "status", "Loading factories…" } },
    }
}

#[component]
pub(crate) fn Signin(#[allow(non_snake_case)] returnTo: Option<String>) -> Element {
    let account = use_resource(settings::load_account);
    match &*account.read() {
        Some(Ok(settings::AccountState::SignedIn(_))) => rsx! {
            Redirect { to: return_to_route(returnTo.as_deref()).unwrap_or(Route::Home {}) }
        },
        Some(Ok(settings::AccountState::AuthDisabled(_))) => rsx! {
            Redirect { to: return_to_route(returnTo.as_deref()).unwrap_or(Route::Home {}) }
        },
        Some(Ok(settings::AccountState::SignedOut)) => rsx! {
            main { class: "signin", "data-testid": "signin", aria_labelledby: "signin-heading",
                h1 { id: "signin-heading", "Sign in to Scarlett" }
                p { "Use your GitHub account to sign in." }
                a { href: "/auth/github/connect", rel: "noreferrer", "Sign in with GitHub" }
                crate::playground::signup::SignupLink { return_to: returnTo }
            }
        },
        Some(Err(error)) => rsx! { { ui::problem_notice(error) } },
        None => rsx! { p { role: "status", "Loading…" } },
    }
}

#[component]
pub(crate) fn Onboarding() -> Element {
    rsx! { FactoryWizard { cancel_project_id: None } }
}

#[component]
pub(crate) fn NewFactory(project_id: String) -> Element {
    rsx! { FactoryWizard { key: "{project_id}", cancel_project_id: Some(project_id) } }
}

#[component]
fn FactoryWizard(cancel_project_id: Option<String>) -> Element {
    let mut step = use_signal(|| 0_u8);
    let mut name = use_signal(String::new);
    let mut state = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let cancel_route = cancel_project_id.map(|project_id| Route::FactoryHome { project_id });
    let navigator = use_navigator();
    rsx! {
        main { class: "center", "data-testid": "onboarding",
            h1 { "Create a factory" }
            p { class: "muted", "Step {step() + 1} of 2" }
            if step() == 0 {
                form {
                    onsubmit: move |event: FormEvent| {
                        event.prevent_default();
                        let Some(value) = ui::form_text(&event, "name").map(|value| value.trim().to_owned()) else { return; };
                        if value.is_empty() {
                            state.set(Some("Enter a factory name.".into()));
                            return;
                        }
                        state.set(None);
                        name.set(value);
                        step.set(1);
                    },
                    label { r#for: "factory-name", "Factory name" }
                    input { id: "factory-name", name: "name", required: true, maxlength: 120,
                        value: "{name}", oninput: move |event| {
                            name.set(event.value());
                            state.set(None);
                        }
                    }
                    ui::Button { primary: true, submit: true, "Continue" }
                    if let Some(route) = cancel_route.clone() {
                        button { r#type: "button", onclick: move |_| {
                            if let Some(external) = navigator.replace(route.clone()) {
                                tracing::warn!(?external, "Expected local route");
                            }
                        }, "Cancel" }
                    }
                }
            } else {
                div { class: "onboarding-confirm", "data-testid": "onboarding-confirm",
                    p { "Factory name: {name()}" }
                    form {
                        onsubmit: move |event: FormEvent| {
                            event.prevent_default();
                            async move {
                                if busy() { return; }
                                busy.set(true);
                                let project_name = name();
                                let result = api::create_project(&project_name).await;
                                state.set(result.as_ref().err().map(ToString::to_string));
                                busy.set(false);
                                if let Ok(project) = result
                                    && let Some(external) = navigator.replace(Route::FactoryHome { project_id: project.id })
                                {
                                    tracing::warn!(?external, "Expected local route");
                                }
                            }
                        },
                        ui::Button { primary: true, submit: true, disabled: busy(), "Create factory" }
                        button { r#type: "button", disabled: busy(), onclick: move |_| {
                            state.set(None);
                            step.set(0);
                        }, "Back" }
                        if let Some(route) = cancel_route.clone() {
                            button { r#type: "button", disabled: busy(), onclick: move |_| {
                                if let Some(external) = navigator.replace(route.clone()) {
                                    tracing::warn!(?external, "Expected local route");
                                }
                            }, "Cancel" }
                        }
                    }
                }
            }
            if let Some(message) = state() {
                ErrorNotice { message }
            }
        }
    }
}

#[component]
pub(crate) fn FactoryHome(project_id: String) -> Element {
    rsx! { FactoryHomePage { project_id } }
}

#[component]
pub(crate) fn Work(project_id: String, item: Option<String>) -> Element {
    rsx! { FactoryBoard { project_id, board_id: "work".to_string(), item } }
}

#[component]
pub(crate) fn CustomBoard(project_id: String, board_id: String, item: Option<String>) -> Element {
    rsx! { FactoryBoard { project_id, board_id, item } }
}

#[component]
fn FactoryBoard(project_id: String, board_id: String, item: Option<String>) -> Element {
    let key = format!("{project_id}/{board_id}/{item:?}");
    let child = rsx! {
        BoardScreen { key: "{key}", project_id: project_id.clone(), board_id: board_id.clone(), item }
    };
    rsx! { FactoryShell { project_id, active: board_id, child } }
}

#[component]
pub(crate) fn WorkIntake(
    project_id: String,
    test: Option<String>,
    rule: Option<String>,
    fragment: String,
) -> Element {
    rsx! { CustomIntake { project_id, board_id: "work".to_string(), test, rule, fragment } }
}

#[component]
pub(crate) fn CustomIntake(
    project_id: String,
    board_id: String,
    test: Option<String>,
    rule: Option<String>,
    fragment: String,
) -> Element {
    let key = format!("{project_id}/{board_id}/{test:?}/{rule:?}/{fragment}");
    let child = rsx! {
        for key in [key] {
            intake::IntakePage {
                key: "{key}",
                project_id: project_id.clone(),
                board_id: board_id.clone(),
                test: test.clone(),
                rule: rule.clone(),
                fragment: fragment.clone(),
            }
        }
    };
    rsx! { FactoryShell { project_id, active: board_id, child } }
}

#[component]
pub(crate) fn BoardSettings(
    project_id: String,
    board_id: String,
    phase_key: Option<String>,
) -> Element {
    let key = format!("{project_id}/{board_id}/{phase_key:?}");
    let child = rsx! {
        for key in [key] {
            board_settings::BoardSettingsPage {
                key: "{key}",
                project_id: project_id.clone(),
                board_id: board_id.clone(),
                phase_key: phase_key.clone(),
            }
        }
    };
    rsx! { FactoryShell { project_id, active: board_id, child } }
}

#[component]
pub(crate) fn CreateBoard(project_id: String) -> Element {
    let child = rsx! {
        create_board::CreateBoardScreen { key: "{project_id}", project_id: project_id.clone() }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

fn evidence_screen(
    kind: screens::run_outputs::ScreenKind,
    project_id: String,
    run_id: String,
    query: &[(&str, Option<String>)],
) -> Element {
    let api = screens::run_outputs::client::Api::new(project_id.clone());
    let run_id_for_key = run_id.clone();
    let mut context =
        screens::run_outputs::ScreenContext::new(project_id, run_id, api);
    context.query = query
        .iter()
        .filter_map(|(key, value)| {
            value
                .as_ref()
                .map(|value| ((*key).to_owned(), value.clone()))
        })
        .collect();
    let key = format!("{}/{run_id_for_key}/{kind:?}/{query:?}", context.project_id);
    rsx! {
        for key in [key] {
            Fragment {
                key: "{key}",
                {screens::run_outputs::render(kind, context.clone())}
            }
        }
    }
}

#[component]
pub(crate) fn RunFiles(
    project_id: String,
    run_id: String,
    scope: Option<String>,
    commit: Option<String>,
) -> Element {
    evidence_screen(
        screens::run_outputs::ScreenKind::Files,
        project_id,
        run_id,
        &[("scope", scope), ("commit", commit)],
    )
}

#[component]
pub(crate) fn RunArtifacts(project_id: String, run_id: String) -> Element {
    evidence_screen(screens::run_outputs::ScreenKind::Artifacts, project_id, run_id, &[])
}

#[component]
pub(crate) fn RunLogs(project_id: String, run_id: String) -> Element {
    evidence_screen(screens::run_outputs::ScreenKind::Logs, project_id, run_id, &[])
}

#[component]
pub(crate) fn RunEvents(project_id: String, run_id: String, view: Option<String>) -> Element {
    evidence_screen(
        screens::run_outputs::ScreenKind::Events,
        project_id,
        run_id,
        &[("view", view)],
    )
}

#[component]
pub(crate) fn RunSettings(project_id: String, run_id: String, view: Option<String>) -> Element {
    evidence_screen(
        screens::run_outputs::ScreenKind::Settings,
        project_id,
        run_id,
        &[("view", view)],
    )
}

#[component]
pub(crate) fn Overview(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Metrics { project_id } } }
}

#[component]
pub(crate) fn Attention(project_id: String) -> Element {
    let child = rsx! {
        attention::AttentionPage { key: "{project_id}", project_id: project_id.clone() }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

pub(crate) fn parity_screen(
    project_id: String,
    kind: screens::evaluations::ScreenKind,
    dataset_id: Option<String>,
    item_id: Option<String>,
    experiment_id: Option<String>,
) -> Element {
    let location = use_router().full_route_string();
    let query = raw_query(&location);
    let key = format!("{project_id}/{kind:?}/{query}/{dataset_id:?}/{item_id:?}/{experiment_id:?}");
    let context = screens::evaluations::ScreenContext {
        project_id: project_id.clone(),
        dataset_id,
        item_id,
        experiment_id,
        query: screens::evaluations::query_pairs(query),
    };
    let active = match kind {
        screens::evaluations::ScreenKind::Experiments
        | screens::evaluations::ScreenKind::CompareExperiments
        | screens::evaluations::ScreenKind::ReviewQueue
        | screens::evaluations::ScreenKind::Experiment => "experiments",
        _ => "datasets",
    };
    let child = rsx! {
        screens::evaluations::Screen { key: "{key}", kind, context }
    };
    rsx! { FactoryShell { project_id, active: active.to_string(), child } }
}

#[component]
pub(crate) fn Datasets(project_id: String) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::Datasets,
        None,
        None,
        None,
    )
}

#[component]
pub(crate) fn Dataset(project_id: String, dataset_id: String) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::Dataset,
        Some(dataset_id),
        None,
        None,
    )
}

#[component]
pub(crate) fn DatasetItem(project_id: String, dataset_id: String, item_id: String) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::Dataset,
        Some(dataset_id),
        Some(item_id),
        None,
    )
}

#[component]
pub(crate) fn DatasetEdit(project_id: String, dataset_id: String) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::DatasetEdit,
        Some(dataset_id),
        None,
        None,
    )
}

#[component]
pub(crate) fn DatasetItemVersions(
    project_id: String,
    dataset_id: String,
    item_id: String,
) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::ItemVersions,
        Some(dataset_id),
        Some(item_id),
        None,
    )
}

#[component]
pub(crate) fn DatasetVersions(project_id: String, dataset_id: String) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::DatasetVersions,
        Some(dataset_id),
        None,
        None,
    )
}

#[component]
pub(crate) fn Experiments(project_id: String) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::Experiments,
        None,
        None,
        None,
    )
}

#[component]
pub(crate) fn CompareExperiments(project_id: String) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::CompareExperiments,
        None,
        None,
        None,
    )
}

#[component]
pub(crate) fn ExperimentReviewQueue(project_id: String) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::ReviewQueue,
        None,
        None,
        None,
    )
}

#[component]
pub(crate) fn Experiment(project_id: String, experiment_id: String) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::Experiment,
        None,
        None,
        Some(experiment_id),
    )
}

#[component]
pub(crate) fn ExperimentItem(
    project_id: String,
    experiment_id: String,
    item_id: String,
) -> Element {
    parity_screen(
        project_id,
        screens::evaluations::ScreenKind::Experiment,
        None,
        Some(item_id),
        Some(experiment_id),
    )
}

#[component]
pub(crate) fn Schedules(project_id: String) -> Element {
    let child = rsx! {
        screens::automations::SchedulesListScreen { key: "{project_id}", project_id: project_id.clone(), workflow_id: None }
    };
    rsx! { FactoryShell { project_id, active: "schedules".to_string(), child } }
}

#[component]
pub(crate) fn Automations(project_id: String) -> Element {
    let child = rsx! {
        screens::automations::AutomationsScreen { key: "{project_id}", project_id: project_id.clone() }
    };
    rsx! { FactoryShell { project_id, active: "automations".to_string(), child } }
}

#[component]
pub(crate) fn AutomationNew(project_id: String) -> Element {
    let child = rsx! {
        screens::automations::AutomationNewScreen { key: "{project_id}", project_id: project_id.clone() }
    };
    rsx! { FactoryShell { project_id, active: "automations".to_string(), child } }
}

#[component]
pub(crate) fn AutomationEdit(project_id: String, id: String) -> Element {
    let child = rsx! {
        screens::automations::AutomationEditScreen { key: "{project_id}/{id}", project_id: project_id.clone(), id }
    };
    rsx! { FactoryShell { project_id, active: "automations".to_string(), child } }
}

#[component]
pub(crate) fn AutomationDetail(project_id: String, id: String) -> Element {
    let child = rsx! {
        screens::automations::AutomationDetailScreen { key: "{project_id}/{id}", project_id: project_id.clone(), id }
    };
    rsx! { FactoryShell { project_id, active: "automations".to_string(), child } }
}

#[component]
pub(crate) fn ScheduleDetail(project_id: String, schedule_id: String) -> Element {
    let child = rsx! {
        screens::automations::ScheduleDetailScreen { key: "{project_id}/{schedule_id}", project_id: project_id.clone(), schedule_id }
    };
    rsx! { FactoryShell { project_id, active: "schedules".to_string(), child } }
}

#[component]
pub(crate) fn WorkflowSchedules(project_id: String, workflow_id: String) -> Element {
    let child = rsx! {
        screens::automations::SchedulesListScreen { key: "{project_id}/{workflow_id}", project_id: project_id.clone(), workflow_id: Some(workflow_id) }
    };
    rsx! { FactoryShell { project_id, active: "schedules".to_string(), child } }
}

#[component]
pub(crate) fn ScorersList(
    project_id: String,
    q: Option<String>,
    source: Option<String>,
    sort: Option<String>,
    dir: Option<String>,
) -> Element {
    let child = rsx! { screens::scorers::list::ScorersListPage { key: "{project_id}", project_id: project_id.clone(), q, source, sort, dir } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn ScorerCreate(project_id: String) -> Element {
    let child = rsx! {
        screens::scorers::editor::ScorerCreatePage { key: "{project_id}", project_id: project_id.clone() }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn ScorerEdit(
    project_id: String,
    scorer_id: String,
    #[allow(non_snake_case)] versionId: Option<String>,
) -> Element {
    let key = format!("{project_id}/{scorer_id}/{versionId:?}");
    let child = rsx! {
        screens::scorers::editor::ScorerEditPage {
            key: "{key}",
            project_id: project_id.clone(),
            scorer_id,
            version_id: versionId,
        }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn ScorerDetail(
    project_id: String,
    scorer_id: String,
    #[allow(non_snake_case)] scoreId: Option<String>,
    entity: Option<String>,
    sort: Option<String>,
    dir: Option<String>,
) -> Element {
    let key = format!("{project_id}/{scorer_id}/{scoreId:?}/{entity:?}/{sort:?}/{dir:?}");
    let child = rsx! {
        screens::scorers::detail::ScorerDetailPage {
            key: "{key}",
            project_id: project_id.clone(),
            scorer_id,
            score_id: scoreId,
            entity,
            sort,
            dir,
        }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn Knowledge(project_id: String) -> Element {
    let flags = features::use_flags();
    let child = match features::availability(&flags.read(), Feature::Knowledge) {
        Availability::Enabled => {
            rsx! {
                knowledge::KnowledgePage { key: "{project_id}", project_id: project_id.clone() }
            }
        }
        Availability::Disabled => {
            rsx! { main { class: "knowledge", h1 { "Knowledge" } p { "Knowledge is not available in this version." } } }
        }
        Availability::Failed(error) => rsx! { { ui::problem_notice(error) } },
        Availability::Loading => rsx! { p { role: "status", "Loading Factory features…" } },
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn KnowledgeExplorer(
    instance: Option<String>,
    page: Option<String>,
    item: Option<String>,
    view: Option<String>,
) -> Element {
    let projects = use_resource(api::projects);
    match &*projects.read() {
        Some(Ok(list)) => {
            let Some(project) = list.first() else {
                return rsx! { Redirect { to: Route::Onboarding {} } };
            };
            let query = [
                ("instance", instance),
                ("page", page),
                ("item", item),
                ("view", view),
            ]
            .into_iter()
            .filter_map(|(key, value)| {
                value
                    .filter(|value| !value.is_empty())
                    .map(|value| format!("{key}={}", api::encode(&value)))
            })
            .collect::<Vec<_>>()
            .join("&");
            let key = format!("{}/{query}", project.id);
            rsx! {
                for key in [key] {
                    screens::knowledge_graph::screen::KnowledgeScreen {
                        key: "{key}",
                        project_id: project.id.clone(),
                        organization: project.name.clone(),
                        initial_query: query.clone(),
                    }
                }
            }
        }
        Some(Err(error)) => rsx! { { ui::problem_notice(error) } },
        None => rsx! { p { role: "status", "Loading factories…" } },
    }
}

#[component]
pub(crate) fn RuleDecisions(
    project_id: String,
    group: Option<String>,
    fragment: String,
) -> Element {
    let key = format!("{project_id}/{group:?}/{fragment}");
    let child = rsx! {
        for key in [key] {
            rule_decisions::RuleDecisionsPage {
                key: "{key}",
                project_id: project_id.clone(),
                group: group.clone(),
                fragment: fragment.clone(),
            }
        }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn Activity(project_id: String) -> Element {
    rsx! { Redirect { to: Route::FactoryHome { project_id } } }
}

#[component]
pub(crate) fn Fleet(project_id: String) -> Element {
    let child = rsx! { fleet::FleetPage { project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "fleet".to_string(), child } }
}

#[component]
pub(crate) fn Metrics(project_id: String) -> Element {
    let child =
        rsx! { overview::OverviewScreen { key: "{project_id}", project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn Insights(
    project_id: String,
    sql: Option<String>,
    name: Option<String>,
    query: Option<String>,
) -> Element {
    let key = format!("{project_id}/{sql:?}/{name:?}/{query:?}");
    let child = rsx! {
        for key in [key] {
            screens::insights::editor::EditorScreen {
                key: "{key}",
                project_id: project_id.clone(),
                initial_sql: sql.clone(),
                initial_name: name.clone(),
                initial_query: query.clone(),
            }
        }
    };
    rsx! { FactoryShell { project_id, active: "insights".to_string(), child } }
}

#[component]
pub(crate) fn InsightsNew(project_id: String) -> Element {
    let api = screens::insights::http::HttpApi::new("").insights_port();
    let child = rsx! {
        screens::insights::templates::NewInsight { key: "{project_id}", project_id: project_id.clone(), api }
    };
    rsx! { FactoryShell { project_id, active: "insights".to_string(), child } }
}

#[component]
pub(crate) fn ObserveMetrics(project_id: String, query: String) -> Element {
    let key = format!("{project_id}/{query}");
    let child = rsx! {
        for key in [key] {
            screens::insights::metrics::MetricsScreen {
                key: "{key}",
                project_id: project_id.clone(),
                query: query.clone(),
            }
        }
    };
    rsx! { FactoryShell { project_id, active: "metrics".to_string(), child } }
}

#[component]
pub(crate) fn V2Insights(project_id: String, query: String) -> Element {
    let (sql, name, saved_query) = insight_params(&query);
    rsx! { Insights { project_id, sql, name, query: saved_query } }
}

#[component]
pub(crate) fn Audit(project_id: String) -> Element {
    let child = rsx! {
        audit::AuditPage { key: "{project_id}", project_id: project_id.clone() }
    };
    rsx! { FactoryShell { project_id, active: "audit".to_string(), child } }
}

#[component]
pub(crate) fn WorkRules(project_id: String, into: Option<String>) -> Element {
    rsx! { Redirect { to: config_route(project_id, "work", into) } }
}

#[component]
pub(crate) fn WorkMoves(project_id: String, into: Option<String>) -> Element {
    rsx! { Redirect { to: config_route(project_id, "work", into) } }
}

#[component]
pub(crate) fn BoardRules(project_id: String, board_id: String, into: Option<String>) -> Element {
    rsx! { Redirect { to: config_route(project_id, &board_id, into) } }
}

#[component]
pub(crate) fn BoardMoves(project_id: String, board_id: String, into: Option<String>) -> Element {
    rsx! { Redirect { to: config_route(project_id, &board_id, into) } }
}

#[component]
pub(crate) fn WorkConfig(project_id: String) -> Element {
    rsx! { BoardSettings { project_id, board_id: "work".to_string(), phase_key: None } }
}

#[component]
pub(crate) fn WorkConfigPhase(project_id: String, phase_key: String) -> Element {
    rsx! { BoardSettings { project_id, board_id: "work".to_string(), phase_key: Some(phase_key) } }
}

#[component]
pub(crate) fn BoardConfig(project_id: String, board_id: String) -> Element {
    rsx! { BoardSettings { project_id, board_id, phase_key: None } }
}

#[component]
pub(crate) fn BoardConfigPhase(project_id: String, board_id: String, phase_key: String) -> Element {
    rsx! { BoardSettings { project_id, board_id, phase_key: Some(phase_key) } }
}

#[component]
pub(crate) fn SettingsSkill(project_id: String, name: String) -> Element {
    let key = format!("{project_id}/{name}");
    rsx! {
        for key in [key] {
            settings::SkillSettingsPage {
                key: "{key}",
                project_id: project_id.clone(),
                name: name.clone(),
            }
        }
    }
}

#[component]
pub(crate) fn WorkSkills(project_id: String) -> Element {
    rsx! { Redirect { to: skills_route(project_id, None) } }
}

#[component]
pub(crate) fn WorkSkill(project_id: String, name: String) -> Element {
    rsx! { Redirect { to: skills_route(project_id, Some(name)) } }
}

#[component]
pub(crate) fn BoardSkills(project_id: String, board_id: String) -> Element {
    let _ = board_id;
    rsx! { Redirect { to: skills_route(project_id, None) } }
}

#[component]
pub(crate) fn BoardSkill(project_id: String, board_id: String, name: String) -> Element {
    let _ = board_id;
    rsx! { Redirect { to: skills_route(project_id, Some(name)) } }
}

#[component]
pub(crate) fn WorkNewSkill(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "new-skill".into() } } }
}

#[component]
pub(crate) fn BoardNewSkill(project_id: String, board_id: String) -> Element {
    let _ = board_id;
    rsx! { Redirect { to: Route::Settings { project_id, section: "new-skill".into() } } }
}

pub(crate) fn platform_screen(section: &str) -> Option<ScreenKind> {
    Some(match section {
        "server" => ScreenKind::Server,
        "models" => ScreenKind::Models,
        "integrations" => ScreenKind::Integrations,
        "sandboxes" => ScreenKind::Sandboxes,
        "security" => ScreenKind::Security,
        "storage" => ScreenKind::Storage,
        "monitoring" => ScreenKind::Monitoring,
        "live-events" => ScreenKind::LiveEvents,
        _ => return None,
    })
}

#[component]
pub(crate) fn PlatformSettings(project_id: String) -> Element {
    platform_page(project_id, ScreenKind::SettingsIndex)
}

#[component]
pub(crate) fn PlatformSettingsSection(project_id: String, section: String) -> Element {
    match platform_screen(&section) {
        Some(kind) => platform_page(project_id, kind),
        None if crate::screens::administration::platform::is_project_settings(&section) => {
            rsx! { Redirect { to: Route::Settings { project_id, section } } }
        }
        None => {
            let child = rsx! { ui::ErrorPage {
                title: "Settings section not found".to_string(),
                message: format!("No platform settings section named “{section}”."),
                child: None,
            } };
            rsx! { FactoryShell { project_id, active: "settings".to_string(), child } }
        }
    }
}

#[component]
pub(crate) fn V2Settings(project_id: String) -> Element {
    platform_page(project_id, ScreenKind::SettingsIndex)
}

#[component]
pub(crate) fn StudioSettings(project_id: String) -> Element {
    platform_page(project_id, ScreenKind::AgentApiSettings)
}

#[component]
pub(crate) fn StudioResources(project_id: String) -> Element {
    platform_page(project_id, ScreenKind::AgentApiResources)
}

fn platform_page(project_id: String, kind: ScreenKind) -> Element {
    let child = rsx! {
        S9Page { key: "{project_id}/{kind:?}", project_id: project_id.clone(), kind }
    };
    rsx! { FactoryShell { project_id, active: "settings".to_string(), child } }
}

#[component]
pub(crate) fn Profile(project_id: String) -> Element {
    rsx! { settings::ProfilePage { project_id, sessions: false } }
}

#[component]
pub(crate) fn ProfileSessions(project_id: String) -> Element {
    rsx! { settings::ProfilePage { project_id, sessions: true } }
}

#[component]
pub(crate) fn SettingsIndex(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "account".into() } } }
}

#[component]
pub(crate) fn SettingsPersonalModels(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "models".into() } } }
}

#[component]
pub(crate) fn SettingsFactoryMemory(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "memory".into() } } }
}

#[component]
pub(crate) fn SettingsEnvironment(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "repositories".into() } } }
}

#[component]
pub(crate) fn SettingsEnvironmentsNew(project_id: String, provider: Option<String>) -> Element {
    let key = format!("{project_id}/environments/new/{provider:?}");
    rsx! {
        for key in [key] {
            crate::screens::configuration::EnvironmentNewScreen {
                key: "{key}",
                project_id: project_id.clone(),
                client: crate::screens::configuration::Client::http(project_id.clone()),
                provider: provider.clone(),
            }
        }
    }
}

#[component]
pub(crate) fn SettingsEnvironmentsEdit(project_id: String, environment_id: String) -> Element {
    let key = format!("{project_id}/environments/{environment_id}/edit");
    rsx! {
        for key in [key] {
            crate::screens::configuration::EnvironmentEditScreen {
                key: "{key}",
                project_id: project_id.clone(),
                client: crate::screens::configuration::Client::http(project_id.clone()),
                environment_id: environment_id.clone(),
            }
        }
    }
}

#[component]
pub(crate) fn SettingsMcpsNew(project_id: String, query: crate::routes::McpNewQuery) -> Element {
    let transport = query.transport;
    let key = format!("{project_id}/mcps/new/{transport:?}");
    rsx! {
        for key in [key] {
            crate::screens::configuration::McpNewScreen {
                key: "{key}",
                project_id: project_id.clone(),
                client: crate::screens::configuration::Client::http(project_id.clone()),
                transport: transport.clone(),
            }
        }
    }
}

#[component]
pub(crate) fn SettingsMcpsEdit(project_id: String, mcp_id: String) -> Element {
    let key = format!("{project_id}/mcps/{mcp_id}/edit");
    rsx! {
        for key in [key] {
            crate::screens::configuration::McpEditScreen {
                key: "{key}",
                project_id: project_id.clone(),
                client: crate::screens::configuration::Client::http(project_id.clone()),
                mcp_id: mcp_id.clone(),
            }
        }
    }
}

#[component]
pub(crate) fn SettingsVariablesNew(project_id: String) -> Element {
    let key = format!("{project_id}/variables/new");
    rsx! {
        for key in [key] {
            crate::screens::configuration::VariableNewScreen {
                key: "{key}",
                project_id: project_id.clone(),
                client: crate::screens::configuration::Client::http(project_id.clone()),
            }
        }
    }
}

#[component]
pub(crate) fn SettingsVariablesEdit(project_id: String, name: String) -> Element {
    let key = format!("{project_id}/variables/{name}/edit");
    rsx! {
        for key in [key] {
            crate::screens::configuration::VariableEditScreen {
                key: "{key}",
                project_id: project_id.clone(),
                client: crate::screens::configuration::Client::http(project_id.clone()),
                name: name.clone(),
            }
        }
    }
}

#[component]
pub(crate) fn SettingsSecretsNew(project_id: String, name: Option<String>) -> Element {
    let key = format!("{project_id}/secrets/new/{name:?}");
    rsx! {
        for key in [key] {
            crate::screens::configuration::SecretNewScreen {
                key: "{key}",
                project_id: project_id.clone(),
                client: crate::screens::configuration::Client::http(project_id.clone()),
                name: name.clone(),
            }
        }
    }
}

#[component]
pub(crate) fn SettingsBoard(
    project_id: String,
    new: Option<String>,
    board: Option<String>,
) -> Element {
    let to = if new.is_some() {
        Route::CreateBoard { project_id }
    } else {
        config_route(project_id, board.as_deref().unwrap_or("work"), None)
    };
    rsx! { Redirect { to } }
}

#[component]
pub(crate) fn FirstFactoryConnections() -> Element {
    let projects = use_resource(api::projects);
    match &*projects.read() {
        Some(Ok(list)) => match list.first() {
            Some(project) => rsx! { Redirect { to: Route::Settings {
                project_id: project.id.clone(),
                section: "connections".into(),
            } } },
            None => rsx! { Redirect { to: Route::Onboarding {} } },
        },
        Some(Err(error)) => rsx! { { ui::problem_notice(error) } },
        None => rsx! { p { role: "status", "Loading factories…" } },
    }
}

#[component]
pub(crate) fn ChannelThread(thread_id: String, sessionId: Option<String>) -> Element {
    let projects = use_resource(api::projects);
    match &*projects.read() {
        Some(Ok(list)) => match list.first() {
            Some(project) => rsx! { Redirect { to: Route::WorkspaceSession {
                project_id: project.id.clone(),
                workspace_id: "channel".into(),
                thread_id,
                sessionId,
            } } },
            None => rsx! { Redirect { to: Route::Onboarding {} } },
        },
        Some(Err(error)) => rsx! { { ui::problem_notice(error) } },
        None => rsx! { p { role: "status", "Loading factories…" } },
    }
}

#[component]
pub(crate) fn Settings(project_id: String, section: String) -> Element {
    let key = format!("{project_id}/{section}");
    rsx! {
        for key in [key] {
            settings::SettingsPage { key: "{key}", project_id: project_id.clone(), section: section.clone() }
        }
    }
}

#[component]
pub(crate) fn WorkspaceSession(
    project_id: String,
    workspace_id: String,
    thread_id: String,
    sessionId: Option<String>,
) -> Element {
    let key = format!("{project_id}/{workspace_id}/{thread_id}/{sessionId:?}");
    let child = rsx! {
        sessions::SessionPage { key: "{key}", project_id: project_id.clone(), workspace_id: Some(workspace_id), session_id_override: sessionId, thread_id }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn UserSession(project_id: String, thread_id: String) -> Element {
    let key = format!("{project_id}/{thread_id}");
    let child = rsx! {
        sessions::SessionPage { key: "{key}", project_id: project_id.clone(), thread_id }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn Card(project_id: String, work_item_id: String) -> Element {
    let key = format!("{project_id}/{work_item_id}");
    let child = rsx! {
        card_page::CardPage { key: "{key}", project_id: project_id.clone(), work_item_id: work_item_id.clone() }
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

async fn s19_access() -> Result<screens::agent_builder::AccessContext, String> {
    match settings::load_account()
        .await
        .map_err(|error| error.to_string())?
    {
        settings::AccountState::AuthDisabled(session) => {
            let access = session.builder_access;
            Ok(screens::agent_builder::AccessContext {
                authenticated: true,
                auth_enabled: false,
                user_id: session.user.and_then(|user| user.user_id),
                can_write_agents: access.can_write_agents,
                can_write_skills: access.can_write_skills,
                can_use_favorites: access.can_use_favorites,
                can_read_infrastructure: access.can_read_infrastructure,
            })
        }
        settings::AccountState::SignedOut => Ok(screens::agent_builder::AccessContext::default()),
        settings::AccountState::SignedIn(session) => {
            let user_id = session
                .user
                .and_then(|user| user.user_id)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| "The signed-in account is missing its user ID.".to_owned())?;
            let access = session.builder_access;
            Ok(screens::agent_builder::AccessContext {
                authenticated: true,
                auth_enabled: true,
                user_id: Some(user_id),
                can_write_agents: access.can_write_agents,
                can_write_skills: access.can_write_skills,
                can_use_favorites: access.can_use_favorites,
                can_read_infrastructure: access.can_read_infrastructure,
            })
        }
    }
}

fn project_route(route: &str, project_id: &str) -> String {
    let (route, fragment) = route
        .split_once('#')
        .map(|(route, fragment)| (route, format!("#{fragment}")))
        .unwrap_or((route, String::new()));
    let (path, search) = route.split_once('?').unwrap_or((route, ""));
    let mut query = screens::agent_builder::parse_query(search);
    query.insert("project".into(), vec![project_id.to_owned()]);
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for (key, values) in query {
        for value in values {
            serializer.append_pair(&key, &value);
        }
    }
    format!("{path}?{}{fragment}", serializer.finish())
}

fn requested_project(route: &str) -> Option<String> {
    route
        .split_once('?')
        .map(|(_, rest)| rest.split('#').next().unwrap_or(rest))
        .map(screens::agent_builder::parse_query)
        .unwrap_or_default()
        .get("project")
        .and_then(|values| values.first())
        .cloned()
}

fn select_project<'a>(
    projects: &'a [api::Project],
    selected: Option<&str>,
    requested: Option<&str>,
) -> Option<&'a api::Project> {
    requested
        .or(selected)
        .and_then(|id| projects.iter().find(|project| project.id == id))
}

fn project_screen_key(
    project_id: &str,
    kind: screens::agent_builder::ScreenKind,
    id: Option<&str>,
    template_slug: Option<&str>,
) -> String {
    format!(
        "{project_id}/{kind:?}/{}/{template_slug:?}",
        id.unwrap_or_default()
    )
}

#[component]
fn S19ProjectScreen(
    project: api::Project,
    projects: Vec<api::Project>,
    access: screens::agent_builder::AccessContext,
    kind: screens::agent_builder::ScreenKind,
    id: Option<String>,
    template_slug: Option<String>,
    query: std::collections::BTreeMap<String, Vec<String>>,
    route: String,
) -> Element {
    let selected_project = try_consume_context::<screens::SelectedProject>();
    let navigator = use_navigator();
    let registration = screens::agent_builder::registration(screens::agent_builder::BuilderClient::new(
        std::sync::Arc::new(screens::agent_builder::HttpTransport),
        project.id.clone(),
    ));
    let mounted_project = project.id.clone();
    use_effect(move || {
        if let Some(selected) = selected_project {
            selected.choose(Some(mounted_project.clone()));
        }
    });
    rsx! {
        div { class: "builder-project-screen",
            screens::agent_builder::ProjectSwitcher {
                projects,
                project_id: project.id.clone(),
                on_select: move |project_id: String| {
                    if let Some(selected) = selected_project {
                        selected.choose(Some(project_id.clone()));
                    }
                    navigator.replace(project_route(&route, &project_id));
                }
            }
            p { class: "builder-project-switch-notice", role: "status",
                "Switching projects closes this screen and discards unsaved changes."
            }
            screens::agent_builder::ProjectScreen {
                registration,
                kind,
                context: screens::agent_builder::ScreenContext {
                    id,
                    template_slug,
                    query,
                    access,
                },
            }
        }
    }
}

fn s19_screen(
    kind: screens::agent_builder::ScreenKind,
    id: Option<String>,
    template_slug: Option<String>,
) -> Element {
    let selected_project = try_consume_context::<screens::SelectedProject>();
    let selected = screens::SelectedProject::current();
    let projects = use_resource(api::projects);
    let access = use_resource(s19_access);
    let navigator = use_navigator();
    let route = try_consume_context::<dioxus::router::RouterContext>()
        .map(|router| router.full_route_string())
        .unwrap_or_default();
    let query = route
        .split_once('?')
        .map(|(_, rest)| rest.split('#').next().unwrap_or(rest))
        .map(screens::agent_builder::parse_query)
        .unwrap_or_default();
    let requested = requested_project(&route);
    match (&*projects.read(), &*access.read()) {
        (Some(Ok(projects)), Some(Ok(access))) => {
            let Some(project) = select_project(projects, selected.as_deref(), requested.as_deref())
            else {
                let route = route.clone();
                return rsx! { screens::agent_builder::ProjectPicker {
                    projects: projects.clone(),
                    on_select: move |project_id: String| {
                        if let Some(selected) = selected_project {
                            selected.choose(Some(project_id.clone()));
                        }
                        navigator.replace(project_route(&route, &project_id));
                    }
                } };
            };
            let key =
                project_screen_key(&project.id, kind, id.as_deref(), template_slug.as_deref());
            rsx! {
                S19ProjectScreen {
                    key: "{key}",
                    project: project.clone(),
                    projects: projects.clone(),
                    access: access.clone(),
                    kind,
                    id,
                    template_slug,
                    query,
                    route,
                }
            }
        }
        (Some(Err(error)), _) => rsx! { { ui::problem_notice(error) } },
        (_, Some(Err(error))) => rsx! { ErrorNotice { message: error.clone() } },
        _ => rsx! { p { role: "status", "Loading…" } },
    }
}

#[component]
pub(crate) fn S19BuilderRoot() -> Element {
    s19_screen(screens::agent_builder::ScreenKind::BuilderRoot, None, None)
}

#[component]
pub(crate) fn S19Agents() -> Element {
    s19_screen(screens::agent_builder::ScreenKind::Agents, None, None)
}

#[component]
pub(crate) fn S19CreateAgent() -> Element {
    s19_screen(screens::agent_builder::ScreenKind::CreateAgent, None, None)
}

#[component]
pub(crate) fn S19EditAgent(id: String) -> Element {
    s19_screen(screens::agent_builder::ScreenKind::EditAgent, Some(id), None)
}

#[component]
pub(crate) fn S19ViewAgent(id: String) -> Element {
    s19_screen(screens::agent_builder::ScreenKind::ViewAgent, Some(id), None)
}

#[component]
pub(crate) fn S19Skills() -> Element {
    s19_screen(screens::agent_builder::ScreenKind::Skills, None, None)
}

#[component]
pub(crate) fn S19CreateSkill() -> Element {
    s19_screen(screens::agent_builder::ScreenKind::CreateSkill, None, None)
}

#[component]
pub(crate) fn S19EditSkill(id: String) -> Element {
    s19_screen(screens::agent_builder::ScreenKind::EditSkill, Some(id), None)
}

#[component]
pub(crate) fn S19ViewSkill(id: String) -> Element {
    s19_screen(screens::agent_builder::ScreenKind::ViewSkill, Some(id), None)
}

#[component]
pub(crate) fn S19Favorites() -> Element {
    s19_screen(screens::agent_builder::ScreenKind::Favorites, None, None)
}

#[component]
pub(crate) fn S19Library() -> Element {
    s19_screen(screens::agent_builder::ScreenKind::Library, None, None)
}

#[component]
pub(crate) fn S19Infrastructure() -> Element {
    s19_screen(screens::agent_builder::ScreenKind::Infrastructure, None, None)
}

#[component]
pub(crate) fn S19Templates() -> Element {
    s19_screen(screens::agent_builder::ScreenKind::Templates, None, None)
}

#[component]
pub(crate) fn S19Template(#[allow(non_snake_case)] templateSlug: String) -> Element {
    s19_screen(screens::agent_builder::ScreenKind::Template, None, Some(templateSlug))
}

#[component]
pub(crate) fn Install() -> Element {
    rsx! { screens::installation::screens::InstallApp { screen: screens::installation::InstallScreen::Welcome } }
}

#[component]
pub(crate) fn InstallWelcome() -> Element {
    rsx! { screens::installation::screens::InstallApp { screen: screens::installation::InstallScreen::Welcome } }
}

#[component]
pub(crate) fn InstallServer() -> Element {
    rsx! { screens::installation::screens::InstallApp { screen: screens::installation::InstallScreen::Server } }
}

#[component]
pub(crate) fn InstallObjectStore() -> Element {
    rsx! { screens::installation::screens::InstallApp { screen: screens::installation::InstallScreen::ObjectStore } }
}

#[component]
pub(crate) fn InstallSandbox() -> Element {
    rsx! { screens::installation::screens::InstallApp { screen: screens::installation::InstallScreen::Sandbox } }
}

#[component]
pub(crate) fn InstallLlm() -> Element {
    rsx! { screens::installation::screens::InstallApp { screen: screens::installation::InstallScreen::Llm } }
}

#[component]
pub(crate) fn InstallGithub() -> Element {
    rsx! { screens::installation::screens::InstallApp { screen: screens::installation::InstallScreen::Github } }
}

#[component]
pub(crate) fn InstallGithubDone() -> Element {
    rsx! { screens::installation::screens::InstallApp { screen: screens::installation::InstallScreen::GithubDone } }
}

#[component]
pub(crate) fn InstallReview() -> Element {
    rsx! { screens::installation::screens::InstallApp { screen: screens::installation::InstallScreen::Review } }
}

#[component]
pub(crate) fn InstallFinishing() -> Element {
    rsx! { screens::installation::screens::InstallApp { screen: screens::installation::InstallScreen::Finishing } }
}

#[component]
pub(crate) fn NotFound(segments: Vec<String>) -> Element {
    let path = segments.join("/");
    rsx! {
        ui::ErrorPage {
            title: "Page not found".to_string(),
            message: format!("/{path} does not match any Scarlett page."),
            child: Some(rsx! { Link { to: Route::Home {}, "Back to Scarlett" } }),
        }
    }
}

#[component]
pub(crate) fn Review(project_id: String) -> Element {
    let catalog = use_resource(use_reactive!(|project_id| async move {
        api::catalog(project_id).await
    }));
    match &*catalog.read() {
        None => rsx! { p { role: "status", "Opening Scarlett…" } },
        Some(Ok(catalog)) if catalog.boards.iter().any(|board| board.id == "review") => rsx! {
            Redirect { to: Route::CustomBoard { project_id, board_id: "review".to_string(), item: None } }
        },
        Some(Ok(_)) => rsx! { Redirect { to: Route::Work { project_id, item: None } } },
        Some(Err(err)) => rsx! { { ui::problem_notice(err) } },
    }
}

#[cfg(test)]
mod legacy_address_tests {
    use super::*;

    #[test]
    fn v2_insights_reads_router_decoded_editor_filters() {
        assert_eq!(
            insight_params("sql=SELECT 'a'&name=Daily+report&query=saved/1"),
            (
                Some("SELECT 'a'".to_owned()),
                Some("Daily+report".to_owned()),
                Some("saved/1".to_owned()),
            )
        );
        assert_eq!(insight_params(""), (None, None, None));
        assert_eq!(
            insight_params("sql=a%41b"),
            (Some("a%41b".to_owned()), None, None)
        );
        assert_eq!(insight_params("sql"), (None, None, None));
    }

    #[test]
    fn run_context_keeps_repeated_router_decoded_filters() {
        let context = parity_context(
            "project".to_owned(),
            Some("run".to_owned()),
            None,
            None,
            "tag=a&tag=c&view=a%41b",
        );
        assert_eq!(context.first("tag"), Some("a"));
        assert_eq!(
            context.query.get("tag").map(Vec::as_slice),
            Some(&["a".to_owned(), "c".to_owned()][..])
        );
        assert_eq!(context.first("view"), Some("a%41b"));
    }

    #[test]
    fn run_context_scopes_the_project_and_run() {
        let context = parity_context(
            "project one".to_owned(),
            Some("run/1".to_owned()),
            None,
            None,
            "view=events/1",
        );
        assert_eq!(context.project_id, "project one");
        assert_eq!(context.run_id.as_deref(), Some("run/1"));
        assert_eq!(context.first("view"), Some("events/1"));
        assert!(context.stage_id.is_none());
        assert!(context.tab.is_none());
    }
}

#[cfg(test)]
mod builder_project_tests {
    use super::*;

    fn factory(id: &str) -> api::Project {
        api::Project {
            id: id.to_owned(),
            name: format!("Factory {id}"),
        }
    }

    #[test]
    fn project_selection_updates_the_address_without_dropping_other_query_values() {
        assert_eq!(
            project_route(
                "/agent-builder/agents?project=alpha&runId=one&runId=two#chat",
                "beta"
            ),
            "/agent-builder/agents?project=beta&runId=one&runId=two#chat"
        );
    }

    #[test]
    fn switching_projects_rekeys_the_screen_so_unsaved_drafts_do_not_carry_over() {
        let alpha = project_screen_key(
            "alpha",
            screens::agent_builder::ScreenKind::EditAgent,
            Some("agent-1"),
            None,
        );
        let beta = project_screen_key(
            "beta",
            screens::agent_builder::ScreenKind::EditAgent,
            Some("agent-1"),
            None,
        );
        let other_agent = project_screen_key(
            "alpha",
            screens::agent_builder::ScreenKind::EditAgent,
            Some("agent-2"),
            None,
        );
        assert_ne!(alpha, beta);
        assert_ne!(alpha, other_agent);
    }

    #[test]
    fn url_project_wins_and_missing_selection_requires_a_choice() {
        let projects = vec![factory("alpha"), factory("beta")];
        let picked = select_project(&projects, Some("alpha"), Some("beta"));
        assert_eq!(picked.map(|project| project.id.as_str()), Some("beta"));
        let requested = select_project(&projects, None, Some("beta"));
        assert_eq!(requested.map(|project| project.id.as_str()), Some("beta"));
        let selected = select_project(&projects, Some("alpha"), None);
        assert_eq!(selected.map(|project| project.id.as_str()), Some("alpha"));
        assert!(select_project(&projects, None, None).is_none());
        assert!(select_project(&projects, None, Some("gamma")).is_none());
        assert!(select_project(&[], None, None).is_none());
    }
}
