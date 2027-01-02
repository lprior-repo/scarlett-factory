use dioxus::prelude::*;

use crate::{
    api, attention, audit,
    board::BoardScreen,
    board_settings, card_page, create_board,
    features::{self, Availability, Feature},
    fleet, intake, knowledge, overview, parity,
    routes::{Route, config_route, raw_query, return_to_route, skills_route},
    rule_decisions, s3, schedules, sessions, settings,
    shell::{ErrorNotice, FactoryShell, Redirect},
    stored_agents, ui,
};

#[component]
pub(crate) fn FactoryHomePage(project_id: String) -> Element {
    let child =
        rsx! { s3::UnavailableScreen { screen: s3::Screen::Home, scope: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "home".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn Start(project_id: String, workflow_id: Option<String>) -> Element {
    let scope = match workflow_id.clone() {
        Some(workflow_id) => format!("{project_id} / {workflow_id}"),
        None => project_id.clone(),
    };
    let child = rsx! { s3::UnavailableScreen { screen: s3::Screen::Start, scope } };
    rsx! { FactoryShell { project_id, active: "start".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn StartPrototype(project_id: String) -> Element {
    let child = rsx! { s3::UnavailableScreen { screen: s3::Screen::StartPrototype, scope: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "start".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn ChatsNew(project_id: String) -> Element {
    let child =
        rsx! { s3::UnavailableScreen { screen: s3::Screen::ChatsNew, scope: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "chats".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn ChatsDetail(project_id: String, chat_id: String) -> Element {
    let child = rsx! { s3::UnavailableScreen { screen: s3::Screen::Chat, scope: format!("{project_id} / {chat_id}") } };
    rsx! { FactoryShell { project_id, active: "chats".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn AskFabro(project_id: String, run_id: Option<String>) -> Element {
    let scope = match run_id {
        Some(run_id) => format!("{project_id} / {run_id}"),
        None => project_id.clone(),
    };
    let child = rsx! { s3::UnavailableScreen { screen: s3::Screen::Ask, scope } };
    rsx! { FactoryShell { project_id, active: "ask".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn RunDetail(project_id: String, run_id: String) -> Element {
    let child = rsx! { s3::UnavailableScreen { screen: s3::Screen::Run, scope: format!("{project_id} / {run_id}") } };
    rsx! { FactoryShell { project_id, active: "home".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn RunAskFabro(project_id: String, run_id: String) -> Element {
    let child = rsx! { s3::UnavailableScreen { screen: s3::Screen::RunAsk, scope: format!("{project_id} / {run_id}") } };
    rsx! { FactoryShell { project_id, active: "ask".to_string(), board_context: false, child } }
}

#[component]
pub(crate) fn StoredAgents() -> Element {
    rsx! { stored_agents::StoredAgents {} }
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
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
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
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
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
        Some(Ok(settings::AccountState::AuthDisabled)) => rsx! {
            Redirect { to: Route::Home {} }
        },
        Some(Ok(settings::AccountState::SignedOut)) => rsx! {
            main { class: "signin", "data-testid": "signin",
                h1 { "Sign in to Scarlett" }
                p { "Use your GitHub account to sign in." }
                a { href: "/auth/github/connect", rel: "noreferrer", "Sign in with GitHub" }
            }
        },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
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
    FactoryHomePage(project_id)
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
    let child = rsx! { BoardScreen { key: "{project_id}/{board_id}", project_id: project_id.clone(), board_id: board_id.clone(), item } };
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
    let child = rsx! {
        intake::IntakePage {
            project_id: project_id.clone(),
            board_id: board_id.clone(),
            test, rule, fragment,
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
    let child = rsx! { board_settings::BoardSettingsPage { project_id: project_id.clone(), board_id: board_id.clone(), phase_key } };
    rsx! { FactoryShell { project_id, active: board_id, child } }
}

#[component]
pub(crate) fn CreateBoard(project_id: String) -> Element {
    let child = rsx! { create_board::CreateBoardScreen { key: "{project_id}", project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn Overview(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Metrics { project_id } } }
}

#[component]
pub(crate) fn Attention(project_id: String) -> Element {
    let child = rsx! { attention::AttentionPage { project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

pub(crate) fn parity_screen(
    project_id: String,
    kind: parity::s16::ScreenKind,
    dataset_id: Option<String>,
    item_id: Option<String>,
    experiment_id: Option<String>,
) -> Element {
    let location = use_router().full_route_string();
    let query = raw_query(&location);
    let key = format!("{project_id}/{kind:?}/{query}/{dataset_id:?}/{item_id:?}/{experiment_id:?}");
    let context = parity::s16::ScreenContext {
        project_id: project_id.clone(),
        dataset_id,
        item_id,
        experiment_id,
        query: parity::s16::query_pairs(query),
    };
    let active = match kind {
        parity::s16::ScreenKind::Experiments
        | parity::s16::ScreenKind::CompareExperiments
        | parity::s16::ScreenKind::ReviewQueue
        | parity::s16::ScreenKind::Experiment => "experiments",
        _ => "datasets",
    };
    let child = rsx! { parity::s16::Screen { key: "{key}", kind, context } };
    rsx! { FactoryShell { project_id, active: active.to_string(), child } }
}

#[component]
pub(crate) fn Datasets(project_id: String) -> Element {
    parity_screen(
        project_id,
        parity::s16::ScreenKind::Datasets,
        None,
        None,
        None,
    )
}

#[component]
pub(crate) fn Dataset(project_id: String, dataset_id: String) -> Element {
    parity_screen(
        project_id,
        parity::s16::ScreenKind::Dataset,
        Some(dataset_id),
        None,
        None,
    )
}

#[component]
pub(crate) fn DatasetItem(project_id: String, dataset_id: String, item_id: String) -> Element {
    parity_screen(
        project_id,
        parity::s16::ScreenKind::Dataset,
        Some(dataset_id),
        Some(item_id),
        None,
    )
}

#[component]
pub(crate) fn DatasetEdit(project_id: String, dataset_id: String) -> Element {
    parity_screen(
        project_id,
        parity::s16::ScreenKind::DatasetEdit,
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
        parity::s16::ScreenKind::ItemVersions,
        Some(dataset_id),
        Some(item_id),
        None,
    )
}

#[component]
pub(crate) fn DatasetVersions(project_id: String, dataset_id: String) -> Element {
    parity_screen(
        project_id,
        parity::s16::ScreenKind::DatasetVersions,
        Some(dataset_id),
        None,
        None,
    )
}

#[component]
pub(crate) fn Experiments(project_id: String) -> Element {
    parity_screen(
        project_id,
        parity::s16::ScreenKind::Experiments,
        None,
        None,
        None,
    )
}

#[component]
pub(crate) fn CompareExperiments(project_id: String) -> Element {
    parity_screen(
        project_id,
        parity::s16::ScreenKind::CompareExperiments,
        None,
        None,
        None,
    )
}

#[component]
pub(crate) fn ExperimentReviewQueue(project_id: String) -> Element {
    parity_screen(
        project_id,
        parity::s16::ScreenKind::ReviewQueue,
        None,
        None,
        None,
    )
}

#[component]
pub(crate) fn Experiment(project_id: String, experiment_id: String) -> Element {
    parity_screen(
        project_id,
        parity::s16::ScreenKind::Experiment,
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
        parity::s16::ScreenKind::Experiment,
        None,
        Some(item_id),
        Some(experiment_id),
    )
}

#[component]
pub(crate) fn Schedules(project_id: String) -> Element {
    let child =
        rsx! { schedules::SchedulesScreen { key: "{project_id}", project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "schedules".to_string(), child } }
}

#[component]
pub(crate) fn Knowledge(project_id: String) -> Element {
    let flags = features::use_flags();
    let child = match features::availability(&flags.read(), Feature::Knowledge) {
        Availability::Enabled => {
            rsx! { knowledge::KnowledgePage { key: "{project_id}", project_id: project_id.clone() } }
        }
        Availability::Disabled => {
            rsx! { main { class: "knowledge", h1 { "Knowledge" } p { "Knowledge is not available in this version." } } }
        }
        Availability::Failed(error) => rsx! { ErrorNotice { message: error.to_string() } },
        Availability::Loading => rsx! { p { role: "status", "Loading Factory features…" } },
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn RuleDecisions(
    project_id: String,
    group: Option<String>,
    fragment: String,
) -> Element {
    let child = rsx! { rule_decisions::RuleDecisionsPage { project_id: project_id.clone(), group, fragment } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn Activity(project_id: String) -> Element {
    rsx! { Redirect { to: Route::FactoryHome { project_id } } }
}

#[component]
pub(crate) fn Fleet(project_id: String) -> Element {
    let child = rsx! { fleet::FleetPage {} };
    rsx! { FactoryShell { project_id, active: "fleet".to_string(), child } }
}

#[component]
pub(crate) fn Metrics(project_id: String) -> Element {
    let child =
        rsx! { overview::OverviewScreen { key: "{project_id}", project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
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
    rsx! { settings::SkillSettingsPage { project_id, name } }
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
    rsx! { crate::parity::s10::EnvironmentNewScreen {
        key: "{project_id}/environments/new/{provider:?}",
        project_id: project_id.clone(),
        client: crate::parity::s10::Client::http(project_id.clone()),
        provider,
    } }
}

#[component]
pub(crate) fn SettingsEnvironmentsEdit(project_id: String, environment_id: String) -> Element {
    rsx! { crate::parity::s10::EnvironmentEditScreen {
        key: "{project_id}/environments/{environment_id}/edit",
        project_id: project_id.clone(),
        client: crate::parity::s10::Client::http(project_id.clone()),
        environment_id,
    } }
}

#[component]
pub(crate) fn SettingsMcpsNew(project_id: String, query: crate::routes::McpNewQuery) -> Element {
    let transport = query.transport;
    rsx! { crate::parity::s10::McpNewScreen {
        key: "{project_id}/mcps/new/{transport:?}",
        project_id: project_id.clone(),
        client: crate::parity::s10::Client::http(project_id.clone()),
        transport,
    } }
}

#[component]
pub(crate) fn SettingsMcpsEdit(project_id: String, mcp_id: String) -> Element {
    rsx! { crate::parity::s10::McpEditScreen {
        key: "{project_id}/mcps/{mcp_id}/edit",
        project_id: project_id.clone(),
        client: crate::parity::s10::Client::http(project_id.clone()),
        mcp_id,
    } }
}

#[component]
pub(crate) fn SettingsVariablesNew(project_id: String) -> Element {
    rsx! { crate::parity::s10::VariableNewScreen {
        key: "{project_id}/variables/new",
        project_id: project_id.clone(),
        client: crate::parity::s10::Client::http(project_id.clone()),
    } }
}

#[component]
pub(crate) fn SettingsVariablesEdit(project_id: String, name: String) -> Element {
    rsx! { crate::parity::s10::VariableEditScreen {
        key: "{project_id}/variables/{name}/edit",
        project_id: project_id.clone(),
        client: crate::parity::s10::Client::http(project_id.clone()),
        name,
    } }
}

#[component]
pub(crate) fn SettingsSecretsNew(project_id: String, name: Option<String>) -> Element {
    rsx! { crate::parity::s10::SecretNewScreen {
        key: "{project_id}/secrets/new/{name:?}",
        project_id: project_id.clone(),
        client: crate::parity::s10::Client::http(project_id.clone()),
        name,
    } }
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
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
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
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading factories…" } },
    }
}

#[component]
pub(crate) fn Settings(project_id: String, section: String) -> Element {
    rsx! { settings::SettingsPage { project_id, section } }
}

#[component]
pub(crate) fn WorkspaceSession(
    project_id: String,
    workspace_id: String,
    thread_id: String,
    sessionId: Option<String>,
) -> Element {
    let child = rsx! { sessions::SessionPage { key: "{project_id}/{workspace_id}/{thread_id}/{sessionId:?}", project_id: project_id.clone(), workspace_id: Some(workspace_id), session_id_override: sessionId, thread_id } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn UserSession(project_id: String, thread_id: String) -> Element {
    let child = rsx! { sessions::SessionPage { key: "{project_id}/{thread_id}", project_id: project_id.clone(), thread_id } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn Card(project_id: String, work_item_id: String) -> Element {
    let child = rsx! { card_page::CardPage { key: "{project_id}/{work_item_id}", project_id: project_id.clone(), work_item_id: work_item_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
pub(crate) fn Install() -> Element {
    rsx! { parity::s2::screens::InstallApp { screen: parity::s2::InstallScreen::Welcome } }
}

#[component]
pub(crate) fn InstallWelcome() -> Element {
    rsx! { parity::s2::screens::InstallApp { screen: parity::s2::InstallScreen::Welcome } }
}

#[component]
pub(crate) fn InstallServer() -> Element {
    rsx! { parity::s2::screens::InstallApp { screen: parity::s2::InstallScreen::Server } }
}

#[component]
pub(crate) fn InstallObjectStore() -> Element {
    rsx! { parity::s2::screens::InstallApp { screen: parity::s2::InstallScreen::ObjectStore } }
}

#[component]
pub(crate) fn InstallSandbox() -> Element {
    rsx! { parity::s2::screens::InstallApp { screen: parity::s2::InstallScreen::Sandbox } }
}

#[component]
pub(crate) fn InstallLlm() -> Element {
    rsx! { parity::s2::screens::InstallApp { screen: parity::s2::InstallScreen::Llm } }
}

#[component]
pub(crate) fn InstallGithub() -> Element {
    rsx! { parity::s2::screens::InstallApp { screen: parity::s2::InstallScreen::Github } }
}

#[component]
pub(crate) fn InstallGithubDone() -> Element {
    rsx! { parity::s2::screens::InstallApp { screen: parity::s2::InstallScreen::GithubDone } }
}

#[component]
pub(crate) fn InstallReview() -> Element {
    rsx! { parity::s2::screens::InstallApp { screen: parity::s2::InstallScreen::Review } }
}

#[component]
pub(crate) fn InstallFinishing() -> Element {
    rsx! { parity::s2::screens::InstallApp { screen: parity::s2::InstallScreen::Finishing } }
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
    let catalog = use_resource({
        let project_id = project_id.clone();
        move || {
            let project_id = project_id.clone();
            async move { api::catalog(project_id).await }
        }
    });
    match &*catalog.read_unchecked() {
        None => rsx! { p { role: "status", "Opening Scarlett…" } },
        Some(Ok(catalog)) if catalog.boards.iter().any(|board| board.id == "review") => rsx! {
            Redirect { to: Route::CustomBoard { project_id, board_id: "review".to_string(), item: None } }
        },
        Some(Ok(_)) => rsx! { Redirect { to: Route::Work { project_id, item: None } } },
        Some(Err(err)) => rsx! { ErrorNotice { message: err.to_string() } },
    }
}
