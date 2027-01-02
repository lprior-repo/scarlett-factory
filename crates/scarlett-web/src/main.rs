#![allow(non_snake_case)]

mod api;
mod attention;
mod audit;
mod board;
mod board_run_queue;
mod board_settings;
mod card_metadata;
mod card_page;
mod card_review;
mod card_run_approval;
mod card_timeline;
mod command_palette;
mod create_board;
mod daily;
mod datasets;
mod dates;
mod factory_switcher;
mod feed;
mod fleet;
mod flow_count;
mod flow_snapshot;
mod goals;
mod intake;
mod intake_history;
mod intake_test;
mod intake_test_result;
mod knowledge;
mod models;
mod new_session;
mod operations;
mod overview;
mod rule_decisions;
mod s3;
mod schedules;
mod sessions;
mod settings;
mod stored_agents;
mod ui;
mod workflow_runs;

use dioxus::prelude::*;

use std::str::FromStr;

use api::{BoardCatalog, Project};
use board::BoardScreen;
use new_session::{CardNewSession, NewSession, UserNewSession, WorkspaceNewSession};
use ui::{Icon, NavItem};
use workflow_runs::{WorkflowDefinition, WorkflowRun, WorkflowRuns, WorkflowSegment, Workflows};

#[derive(Clone, Debug, PartialEq, Routable)]
enum Route {
    #[cfg_attr(not(test), layout(AppShell))]
    #[cfg_attr(test, layout(NavigateFixture))]
    #[route("/")]
    Home {},
    #[route("/onboarding")]
    Onboarding {},
    #[route("/factories/:project_id")]
    FactoryHome { project_id: String },
    /// Deep links kept for the UI-S3 design; they render `s3::NotMounted` because
    /// the endpoints these screens need are not served by this server.
    #[route("/factories/:project_id/home")]
    FactoryHomePage { project_id: String },
    #[route("/factories/:project_id/start/prototype")]
    StartPrototype { project_id: String },
    #[route("/factories/:project_id/start?:workflow_id")]
    Start {
        project_id: String,
        workflow_id: Option<String>,
    },
    #[route("/factories/:project_id/chats/new")]
    ChatsNew { project_id: String },
    #[route("/factories/:project_id/chats/:chat_id")]
    ChatsDetail { project_id: String, chat_id: String },
    #[route("/factories/:project_id/ask-fabro?:run_id")]
    AskFabro { project_id: String, run_id: Option<String> },
    #[route("/factories/:project_id/runs/:run_id")]
    RunDetail { project_id: String, run_id: String },
    #[route("/factories/:project_id/runs/:run_id/ask")]
    RunAskFabro { project_id: String, run_id: String },
    #[route("/factories/:project_id/new-factory")]
    NewFactory { project_id: String },
    #[route("/factories/:project_id/work?:item")]
    Work {
        project_id: String,
        item: Option<String>,
    },
    #[route("/factories/:project_id/boards/:board_id?:item")]
    CustomBoard {
        project_id: String,
        board_id: String,
        item: Option<String>,
    },
    #[route("/factories/:project_id/work/intake?:test&:rule#:fragment")]
    WorkIntake {
        project_id: String,
        test: Option<String>,
        rule: Option<String>,
        fragment: String,
    },
    #[route("/factories/:project_id/boards/:board_id/intake?:test&:rule#:fragment")]
    CustomIntake {
        project_id: String,
        board_id: String,
        test: Option<String>,
        rule: Option<String>,
        fragment: String,
    },
    #[route("/factories/:project_id/work/config")]
    WorkConfig { project_id: String },
    #[route("/factories/:project_id/work/config/:phase_key")]
    WorkConfigPhase {
        project_id: String,
        phase_key: String,
    },
    #[route("/factories/:project_id/boards/:board_id/config")]
    BoardConfig {
        project_id: String,
        board_id: String,
    },
    #[route("/factories/:project_id/boards/:board_id/config/:phase_key")]
    BoardConfigPhase {
        project_id: String,
        board_id: String,
        phase_key: String,
    },
    #[route("/factories/:project_id/boards/:board_id/settings?:phase_key")]
    BoardSettings {
        project_id: String,
        board_id: String,
        phase_key: Option<String>,
    },
    #[route("/factories/:project_id/new-board")]
    CreateBoard { project_id: String },
    #[route("/factories/:project_id/rules?:group#:fragment")]
    RuleDecisions {
        project_id: String,
        group: Option<String>,
        fragment: String,
    },
    #[route("/factories/:project_id/activity")]
    Activity { project_id: String },
    #[route("/factories/:project_id/metrics")]
    Metrics { project_id: String },
    #[route("/factories/:project_id/fleet")]
    Fleet { project_id: String },
    #[route("/factories/:project_id/audit")]
    Audit { project_id: String },
    #[route("/factories/:project_id/work/rules?:into")]
    WorkRules {
        project_id: String,
        into: Option<String>,
    },
    #[route("/factories/:project_id/work/moves?:into")]
    WorkMoves {
        project_id: String,
        into: Option<String>,
    },
    #[route("/factories/:project_id/boards/:board_id/rules?:into")]
    BoardRules {
        project_id: String,
        board_id: String,
        into: Option<String>,
    },
    #[route("/factories/:project_id/boards/:board_id/moves?:into")]
    BoardMoves {
        project_id: String,
        board_id: String,
        into: Option<String>,
    },
    #[route("/factories/:project_id/overview")]
    Overview { project_id: String },
    #[route("/factories/:project_id/attention")]
    Attention { project_id: String },
    #[route("/factories/:project_id/datasets?:dataset_id")]
    Datasets {
        project_id: String,
        dataset_id: Option<String>,
    },
    #[route("/factories/:project_id/schedules")]
    Schedules { project_id: String },
    #[route("/factories/:project_id/knowledge")]
    Knowledge { project_id: String },
    #[route("/factories/:project_id/settings")]
    SettingsIndex { project_id: String },
    #[route("/factories/:project_id/settings/board?:new&:board")]
    SettingsBoard {
        project_id: String,
        new: Option<String>,
        board: Option<String>,
    },
    #[route("/factories/:project_id/settings/skills/:name")]
    SettingsSkill { project_id: String, name: String },
    #[route("/factories/:project_id/work/skills")]
    WorkSkills { project_id: String },
    #[route("/factories/:project_id/work/skills/:name")]
    WorkSkill { project_id: String, name: String },
    #[route("/factories/:project_id/boards/:board_id/skills")]
    BoardSkills {
        project_id: String,
        board_id: String,
    },
    #[route("/factories/:project_id/boards/:board_id/skills/:name")]
    BoardSkill {
        project_id: String,
        board_id: String,
        name: String,
    },
    #[route("/factories/:project_id/work/new-skill")]
    WorkNewSkill { project_id: String },
    #[route("/factories/:project_id/boards/:board_id/new-skill")]
    BoardNewSkill {
        project_id: String,
        board_id: String,
    },
    #[route("/factories/:project_id/settings/personal-models")]
    SettingsPersonalModels { project_id: String },
    #[route("/factories/:project_id/settings/factory-memory")]
    SettingsFactoryMemory { project_id: String },
    #[route("/factories/:project_id/settings/environment")]
    SettingsEnvironment { project_id: String },
    #[route("/factories/:project_id/settings/:section")]
    Settings { project_id: String, section: String },
    #[route("/factories/:project_id/workspaces/:workspace_id/threads/:thread_id?:sessionId")]
    WorkspaceSession {
        project_id: String,
        workspace_id: String,
        thread_id: String,
        sessionId: Option<String>,
    },
    #[route("/factories/:project_id/user/threads/:thread_id")]
    UserSession {
        project_id: String,
        thread_id: String,
    },
    #[route("/factories/:project_id/cards/:work_item_id")]
    Card {
        project_id: String,
        work_item_id: String,
    },
    #[route("/settings/connections")]
    FirstFactoryConnections {},
    #[route("/settings/:section")]
    GlobalSettings { section: String },
    #[route("/signin?:returnTo")]
    Signin {
        #[allow(non_snake_case)]
        returnTo: Option<String>,
    },
    #[route("/threads/:thread_id?:sessionId")]
    ChannelThread {
        thread_id: String,
        sessionId: Option<String>,
    },
    #[route("/factories/:project_id/new")]
    NewSession { project_id: String },
    #[route("/factories/:project_id/user/new/:draft_session_id")]
    UserNewSession {
        project_id: String,
        draft_session_id: String,
    },
    #[route("/factories/:project_id/cards/:work_item_id/new/:draft_session_id")]
    CardNewSession {
        project_id: String,
        work_item_id: String,
        draft_session_id: String,
    },
    #[route("/factories/:project_id/workspaces/:workspace_id/new/:draft_session_id")]
    WorkspaceNewSession {
        project_id: String,
        workspace_id: String,
        draft_session_id: String,
    },
    #[route("/factories/:project_id/review")]
    Review { project_id: String },
    #[route("/stored-agents")]
    StoredAgents {},
    #[route("/workflows")]
    Workflows {},
    #[route("/workflows/:workflow_id")]
    WorkflowDefinition { workflow_id: WorkflowSegment },
    #[route("/workflows/:workflow_id/runs?:page")]
    WorkflowRuns {
        workflow_id: WorkflowSegment,
        page: Option<u32>,
    },
    #[route("/workflows/:workflow_id/runs/:run_id")]
    WorkflowRun {
        workflow_id: WorkflowSegment,
        run_id: WorkflowSegment,
    },
    #[route("/:..segments")]
    NotFound { segments: Vec<String> },
}

fn main() {
    #[cfg(target_arch = "wasm32")]
    std::panic::set_hook(Box::new(|panic| {
        web_sys::console::error_1(&panic.to_string().into());
    }));
    settings::apply_stored_theme();
    dioxus::launch(App);
}

#[component]
fn App() -> Element {
    let features = use_resource(api::features);
    use_context_provider(|| features);
    use_context_provider(|| Signal::new(card_metadata::Drafts::default()));
    rsx! {
        document::Stylesheet { href: asset!("/assets/factory.css") }
        document::Link { rel: "icon", href: asset!("/assets/favicon.svg"), r#type: "image/svg+xml" }
        Router::<Route> {}
    }
}

#[derive(Clone, Copy)]
struct Palette(Signal<bool>);

#[component]
fn AppShell() -> Element {
    let is_open = use_signal(|| false);
    use_context_provider(|| Palette(is_open));

    command_palette::use_shortcuts(is_open);

    rsx! {
        Outlet::<Route> {}
        command_palette::CommandPalette { is_open }
    }
}

#[component]
fn StoredAgents() -> Element {
    rsx! { stored_agents::StoredAgents {} }
}

#[component]
fn Home() -> Element {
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
fn GlobalSettings(section: String) -> Element {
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

fn return_to_route(raw: Option<&str>) -> Option<Route> {
    let raw = raw?;
    if raw.starts_with('/') && !raw.starts_with("//") && !raw.starts_with("/\\") {
        Route::from_str(raw)
            .ok()
            .filter(|route| !matches!(route, Route::NotFound { .. }))
    } else {
        None
    }
}

#[component]
fn Signin(#[allow(non_snake_case)] returnTo: Option<String>) -> Element {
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
fn Redirect(to: Route) -> Element {
    let navigator = use_navigator();
    use_effect(use_reactive!(|to| {
        if let Some(external) = navigator.replace(to) {
            tracing::warn!(?external, "Expected local route");
        }
    }));
    rsx! { p { role: "status", "Opening Scarlett…" } }
}

#[component]
fn Onboarding() -> Element {
    rsx! { FactoryWizard { cancel_project_id: None } }
}

#[component]
fn NewFactory(project_id: String) -> Element {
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
                        let Some(value) = form_text(&event, "name").map(|value| value.trim().to_owned()) else { return; };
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

fn factory_home_empty(project_id: String) -> Element {
    rsx! {
        main { class: "center",
            ui::EmptyState {
                title: "No boards installed.".to_string(),
                description: None,
                child: Some(rsx! { Link { to: Route::CreateBoard { project_id }, "Create a board" } }),
            }
        }
    }
}

#[component]
fn FactoryHome(project_id: String) -> Element {
    let child = factory_home_empty(project_id.clone());
    rsx! { FactoryShell { project_id, active: String::new(), child } }
}

#[component]
fn FactoryHomePage(project_id: String) -> Element {
    rsx! { s3::NotMounted { screen: s3::Screen::Home, scope: project_id } }
}

#[component]
fn Start(project_id: String, workflow_id: Option<String>) -> Element {
    let scope = match workflow_id {
        Some(workflow_id) => format!("{project_id} / {workflow_id}"),
        None => project_id,
    };
    rsx! { s3::NotMounted { screen: s3::Screen::Start, scope } }
}

#[component]
fn StartPrototype(project_id: String) -> Element {
    rsx! { s3::NotMounted { screen: s3::Screen::StartPrototype, scope: project_id } }
}

#[component]
fn ChatsNew(project_id: String) -> Element {
    rsx! { s3::NotMounted { screen: s3::Screen::ChatsNew, scope: project_id } }
}

#[component]
fn ChatsDetail(project_id: String, chat_id: String) -> Element {
    rsx! { s3::NotMounted { screen: s3::Screen::Chat, scope: format!("{project_id} / {chat_id}") } }
}

#[component]
fn AskFabro(project_id: String, run_id: Option<String>) -> Element {
    let scope = match run_id {
        Some(run_id) => format!("{project_id} / {run_id}"),
        None => project_id,
    };
    rsx! { s3::NotMounted { screen: s3::Screen::Ask, scope } }
}

#[component]
fn RunDetail(project_id: String, run_id: String) -> Element {
    rsx! { s3::NotMounted { screen: s3::Screen::Run, scope: format!("{project_id} / {run_id}") } }
}

#[component]
fn RunAskFabro(project_id: String, run_id: String) -> Element {
    rsx! { s3::NotMounted { screen: s3::Screen::RunAsk, scope: format!("{project_id} / {run_id}") } }
}

fn board_route(project_id: &str, board_id: &str, item: Option<String>) -> Route {
    if board_id == "work" {
        Route::Work {
            project_id: project_id.into(),
            item,
        }
    } else {
        Route::CustomBoard {
            project_id: project_id.into(),
            board_id: board_id.into(),
            item,
        }
    }
}

#[component]
fn Work(project_id: String, item: Option<String>) -> Element {
    rsx! { FactoryBoard { project_id, board_id: "work".to_string(), item } }
}

#[component]
fn CustomBoard(project_id: String, board_id: String, item: Option<String>) -> Element {
    rsx! { FactoryBoard { project_id, board_id, item } }
}

#[component]
fn FactoryBoard(project_id: String, board_id: String, item: Option<String>) -> Element {
    let child = rsx! { BoardScreen { key: "{project_id}/{board_id}", project_id: project_id.clone(), board_id: board_id.clone(), item } };
    rsx! { FactoryShell { project_id, active: board_id, child } }
}

type FactoryShellData = Resource<Result<(Project, BoardCatalog), api::ApiError>>;

#[component]
fn FactoryShell(project_id: String, active: String, child: Element) -> Element {
    let shell = use_resource(use_reactive!(|project_id| async move {
        futures::try_join!(api::project(&project_id), api::catalog(project_id.clone()))
    }));
    use_context_provider(|| shell);
    match &*shell.read() {
        Some(Ok((project, catalog))) if project.id == project_id => {
            if active.is_empty() {
                if let Some(board) = catalog.boards.first() {
                    return rsx! { Redirect { to: board_route(&project.id, &board.id, None) } };
                }
                if catalog.work_needs_repair() {
                    return rsx! { Redirect { to: Route::BoardSettings { project_id: project.id.clone(), board_id: "work".into(), phase_key: None } } };
                }
            }
            rsx! { FactoryFrame { key: "{project.id}", project_id: project.id.clone(), active, child } }
        }
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        Some(Ok(_)) | None => rsx! { p { role: "status", "Loading factory..." } },
    }
}

#[component]
fn FactoryFrame(project_id: String, active: String, child: Element) -> Element {
    let feed = feed::use_project_feed(&project_id);
    use_context_provider(|| feed);
    rsx! {
        div { class: "app-frame",
            Sidebar { active }
            {child}
        }
    }
}

#[component]
fn WorkIntake(
    project_id: String,
    test: Option<String>,
    rule: Option<String>,
    fragment: String,
) -> Element {
    rsx! { CustomIntake { project_id, board_id: "work".to_string(), test, rule, fragment } }
}

#[component]
fn CustomIntake(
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
fn BoardSettings(project_id: String, board_id: String, phase_key: Option<String>) -> Element {
    let child = rsx! { board_settings::BoardSettingsPage { project_id: project_id.clone(), board_id: board_id.clone(), phase_key } };
    rsx! { FactoryShell { project_id, active: board_id, child } }
}

#[component]
fn CreateBoard(project_id: String) -> Element {
    let child = rsx! { create_board::CreateBoardScreen { key: "{project_id}", project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn Overview(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Metrics { project_id } } }
}

#[component]
fn Attention(project_id: String) -> Element {
    let child = rsx! { attention::AttentionPage { project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn Datasets(project_id: String, dataset_id: Option<String>) -> Element {
    let child = rsx! { datasets::DatasetsPage { project_id: project_id.clone(), dataset_id } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn Schedules(project_id: String) -> Element {
    let child =
        rsx! { schedules::SchedulesScreen { key: "{project_id}", project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "schedules".to_string(), child } }
}

#[component]
fn Knowledge(project_id: String) -> Element {
    let features = use_context::<Resource<Result<api::Features, api::ApiError>>>();
    let child = match &*features.read() {
        Some(Ok(features)) if features.knowledge => {
            rsx! { knowledge::KnowledgePage { key: "{project_id}", project_id: project_id.clone() } }
        }
        Some(Ok(_)) => {
            rsx! { main { class: "knowledge", h1 { "Knowledge" } p { "Knowledge is not available in this version." } } }
        }
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading Factory features…" } },
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn RuleDecisions(project_id: String, group: Option<String>, fragment: String) -> Element {
    let child = rsx! { rule_decisions::RuleDecisionsPage { project_id: project_id.clone(), group, fragment } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn Activity(project_id: String) -> Element {
    rsx! { Redirect { to: Route::FactoryHome { project_id } } }
}

#[component]
fn Fleet(project_id: String) -> Element {
    let child = rsx! { fleet::FleetPage {} };
    rsx! { FactoryShell { project_id, active: "fleet".to_string(), child } }
}

#[component]
fn Metrics(project_id: String) -> Element {
    let child =
        rsx! { overview::OverviewScreen { key: "{project_id}", project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn Audit(project_id: String) -> Element {
    let child = rsx! {
        audit::AuditPage { key: "{project_id}", project_id: project_id.clone() }
    };
    rsx! { FactoryShell { project_id, active: "audit".to_string(), child } }
}

fn config_route(project_id: String, board_id: &str, into: Option<String>) -> Route {
    match (board_id == "work", into) {
        (true, None) => Route::WorkConfig { project_id },
        (true, Some(phase_key)) => Route::WorkConfigPhase {
            project_id,
            phase_key,
        },
        (false, None) => Route::BoardConfig {
            project_id,
            board_id: board_id.into(),
        },
        (false, Some(phase_key)) => Route::BoardConfigPhase {
            project_id,
            board_id: board_id.into(),
            phase_key,
        },
    }
}

#[component]
fn WorkRules(project_id: String, into: Option<String>) -> Element {
    rsx! { Redirect { to: config_route(project_id, "work", into) } }
}

#[component]
fn WorkMoves(project_id: String, into: Option<String>) -> Element {
    rsx! { Redirect { to: config_route(project_id, "work", into) } }
}

#[component]
fn BoardRules(project_id: String, board_id: String, into: Option<String>) -> Element {
    rsx! { Redirect { to: config_route(project_id, &board_id, into) } }
}

#[component]
fn BoardMoves(project_id: String, board_id: String, into: Option<String>) -> Element {
    rsx! { Redirect { to: config_route(project_id, &board_id, into) } }
}

#[component]
fn WorkConfig(project_id: String) -> Element {
    rsx! { BoardSettings { project_id, board_id: "work".to_string(), phase_key: None } }
}

#[component]
fn WorkConfigPhase(project_id: String, phase_key: String) -> Element {
    rsx! { BoardSettings { project_id, board_id: "work".to_string(), phase_key: Some(phase_key) } }
}

#[component]
fn BoardConfig(project_id: String, board_id: String) -> Element {
    rsx! { BoardSettings { project_id, board_id, phase_key: None } }
}

#[component]
fn BoardConfigPhase(project_id: String, board_id: String, phase_key: String) -> Element {
    rsx! { BoardSettings { project_id, board_id, phase_key: Some(phase_key) } }
}

#[component]
fn SettingsSkill(project_id: String, name: String) -> Element {
    rsx! { settings::SkillSettingsPage { project_id, name } }
}

fn skills_route(project_id: String, name: Option<String>) -> Route {
    match name {
        Some(name) => Route::SettingsSkill { project_id, name },
        None => Route::Settings {
            project_id,
            section: "skills".into(),
        },
    }
}

#[component]
fn WorkSkills(project_id: String) -> Element {
    rsx! { Redirect { to: skills_route(project_id, None) } }
}

#[component]
fn WorkSkill(project_id: String, name: String) -> Element {
    rsx! { Redirect { to: skills_route(project_id, Some(name)) } }
}

#[component]
fn BoardSkills(project_id: String, board_id: String) -> Element {
    let _ = board_id;
    rsx! { Redirect { to: skills_route(project_id, None) } }
}

#[component]
fn BoardSkill(project_id: String, board_id: String, name: String) -> Element {
    let _ = board_id;
    rsx! { Redirect { to: skills_route(project_id, Some(name)) } }
}

#[component]
fn WorkNewSkill(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "new-skill".into() } } }
}

#[component]
fn BoardNewSkill(project_id: String, board_id: String) -> Element {
    let _ = board_id;
    rsx! { Redirect { to: Route::Settings { project_id, section: "new-skill".into() } } }
}

#[component]
fn SettingsIndex(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "account".into() } } }
}

#[component]
fn SettingsPersonalModels(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "models".into() } } }
}

#[component]
fn SettingsFactoryMemory(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "memory".into() } } }
}

#[component]
fn SettingsEnvironment(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "repositories".into() } } }
}

#[component]
fn SettingsBoard(project_id: String, new: Option<String>, board: Option<String>) -> Element {
    let to = if new.is_some() {
        Route::CreateBoard { project_id }
    } else {
        config_route(project_id, board.as_deref().unwrap_or("work"), None)
    };
    rsx! { Redirect { to } }
}

#[component]
fn FirstFactoryConnections() -> Element {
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
fn ChannelThread(thread_id: String, sessionId: Option<String>) -> Element {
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
fn Settings(project_id: String, section: String) -> Element {
    rsx! { settings::SettingsPage { project_id, section } }
}

#[component]
fn WorkspaceSession(
    project_id: String,
    workspace_id: String,
    thread_id: String,
    sessionId: Option<String>,
) -> Element {
    let child = rsx! { sessions::SessionPage { key: "{project_id}/{workspace_id}/{thread_id}/{sessionId:?}", project_id: project_id.clone(), workspace_id: Some(workspace_id), session_id_override: sessionId, thread_id } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn UserSession(project_id: String, thread_id: String) -> Element {
    let child = rsx! { sessions::SessionPage { key: "{project_id}/{thread_id}", project_id: project_id.clone(), thread_id } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn Card(project_id: String, work_item_id: String) -> Element {
    let child = rsx! { card_page::CardPage { key: "{project_id}/{work_item_id}", project_id: project_id.clone(), work_item_id: work_item_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

fn intake_route(project_id: &str, board_id: &str) -> Route {
    intake_focus(project_id, board_id, None, None, String::new())
}

fn intake_focus(
    project_id: &str,
    board_id: &str,
    test: Option<String>,
    rule: Option<String>,
    fragment: String,
) -> Route {
    if board_id == "work" {
        Route::WorkIntake {
            project_id: project_id.to_owned(),
            test,
            rule,
            fragment,
        }
    } else {
        Route::CustomIntake {
            project_id: project_id.to_owned(),
            board_id: board_id.to_owned(),
            test,
            rule,
            fragment,
        }
    }
}

#[component]
fn Sidebar(active: String) -> Element {
    let mut menu_open = use_signal(|| false);
    let Palette(mut palette) = use_context();
    let route = use_route::<Route>();
    let attention_selected = matches!(route, Route::Attention { .. });
    let metrics_selected = matches!(route, Route::Metrics { .. } | Route::Overview { .. });
    let audit_selected = matches!(route, Route::Audit { .. });
    let schedules_selected = matches!(route, Route::Schedules { .. });
    let features = use_context::<Resource<Result<api::Features, api::ApiError>>>();
    let shell = use_context::<FactoryShellData>();
    let shell = shell.read();
    let Some(Ok((project, catalog))) = &*shell else {
        return rsx! {};
    };
    let knowledge_enabled = matches!(&*features.read(), Some(Ok(features)) if features.knowledge);
    rsx! {
        aside { class: "sidebar", "data-expanded": menu_open().to_string(),
            div { class: "brand-row",
                Link { to: Route::Home {}, class: "brand",
                    img { src: asset!("/assets/favicon.svg"), alt: "", width: "28", height: "28" }
                    "Scarlett"
                }
                button { class: "menu-toggle", aria_expanded: menu_open(), aria_controls: "factory-navigation",
                    onclick: move |_| menu_open.toggle(),
                    {Icon::Menu.draw()}
                    "Menu"
                }
            }
            div { id: "factory-navigation",
                factory_switcher::FactorySwitcher { project_id: project.id.clone(), project_name: project.name.clone() }
                button { class: "command-launcher", onclick: move |_| palette.set(true),
                    {Icon::Search.draw()} "Commands" kbd { "Ctrl K" }
                }
                nav { aria_label: "Workspace", class: "workspace-nav",
                    if let Some(work) = catalog.boards.iter().find(|board| board.id == "work") {
                        NavItem { to: board_route(&project.id, &work.id, None), icon: Icon::Work, label: "Work",
                            active: active == "work" && matches!(route, Route::Work { .. } | Route::CustomBoard { .. }) }
                    }
                    NavItem { to: Route::Attention { project_id: project.id.clone() }, active: attention_selected, icon: Icon::Attention, label: "Needs Attention" }
                    NavItem { to: Route::Metrics { project_id: project.id.clone() }, active: metrics_selected, icon: Icon::Operations, label: "Operations" }
                    NavItem { to: Route::Audit { project_id: project.id.clone() }, active: audit_selected, icon: Icon::Audit, label: "Audit" }
                    NavItem { to: Route::Schedules { project_id: project.id.clone() }, active: schedules_selected, icon: Icon::Calendar, label: "Schedules" }
                    NavItem { to: Route::Fleet { project_id: project.id.clone() }, active: matches!(route, Route::Fleet { .. }), icon: Icon::Fleet, label: "Fleet" }
                }
                nav { aria_label: "Boards",
                    p { class: "nav-caption", "Boards" }
                    if catalog.work_needs_repair() {
                        NavItem { to: Route::BoardSettings { project_id: project.id.clone(), board_id: "work".into(), phase_key: None }, icon: Icon::Sliders, label: "Repair Work" }
                    }
                    for board in catalog.boards.iter().filter(|board| board.id != "work") {
                        NavItem { key: "{board.id}", to: board_route(&project.id, &board.id, None), class: "board-link",
                            active: board.id == active && matches!(route, Route::CustomBoard { .. }),
                            icon: Icon::Work, label: board.name.as_ref().unwrap_or(&board.title).clone() }
                    }
                    NavItem { to: Route::CreateBoard { project_id: project.id.clone() }, active: matches!(route, Route::CreateBoard { .. }), icon: Icon::Add, label: "New board" }
                }
                nav { aria_label: "Factory",
                    p { class: "nav-caption", "Factory" }
                    if !active.is_empty() {
                        NavItem { to: intake_route(&project.id, &active), active: matches!(route, Route::WorkIntake { .. } | Route::CustomIntake { .. }), icon: Icon::Routing, label: "Routing" }
                        NavItem { to: Route::BoardSettings { project_id: project.id.clone(), board_id: active.clone(), phase_key: None },
                            active: matches!(route, Route::BoardSettings { .. } | Route::WorkConfig { .. } | Route::WorkConfigPhase { .. } | Route::BoardConfig { .. } | Route::BoardConfigPhase { .. }),
                            icon: Icon::Sliders, label: "Board settings" }
                    }
                    if knowledge_enabled {
                        NavItem { to: Route::Knowledge { project_id: project.id.clone() }, active: matches!(route, Route::Knowledge { .. }), icon: Icon::Book, label: "Knowledge" }
                    }
                    NavItem { to: Route::Datasets { project_id: project.id.clone(), dataset_id: None }, active: matches!(route, Route::Datasets { .. }), icon: Icon::Data, label: "Datasets" }
                    NavItem { to: Route::Workflows {}, icon: Icon::Workflow, label: "Workflows" }
                    NavItem { to: Route::StoredAgents {}, icon: Icon::Agent, label: "Stored agents" }
                    NavItem { to: Route::Settings { project_id: project.id.clone(), section: "preferences".into() }, active: matches!(route, Route::Settings { .. }), icon: Icon::Settings, label: "Settings" }
                }
                details { class: "recent-sessions",
                    summary { {Icon::Sessions.draw()} "Sessions" }
                    sessions::SessionSidebar { project_id: project.id.clone() }
                }
            }
        }
    }
}

#[component]
fn ErrorNotice(message: String) -> Element {
    rsx! { p { class: "error", role: "alert", "{message}" } }
}

fn parse_workflow_input(input: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(input).map_err(|error| format!("Invalid JSON input: {error}"))
}

fn form_text(event: &FormEvent, name: &str) -> Option<String> {
    match event.get_first(name)? {
        FormValue::Text(value) => Some(value),
        FormValue::File(_) => None,
    }
}

#[component]
fn NotFound(segments: Vec<String>) -> Element {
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
fn Review(project_id: String) -> Element {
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

#[cfg(test)]
#[component]
fn NavigateFixture() -> Element {
    let current = use_route::<Route>();
    use_effect(move || {
        if matches!(
            &current,
            Route::Start { workflow_id: Some(workflow_id), .. } if workflow_id == "first"
        ) {
            router().push(Route::Start {
                project_id: "f1".to_owned(),
                workflow_id: Some("second".to_owned()),
            });
        }
    });
    rsx! { Outlet::<Route> {} }
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, str::FromStr};

    use dioxus::{
        core::{DynamicNode, NoOpMutations, TemplateNode},
        history::MemoryHistory,
        prelude::*,
        router::components::HistoryProvider,
    };

    use super::Route;

    #[derive(Clone, Debug, PartialEq, Props)]
    struct RoutedFixtureProps {
        path: String,
    }

    #[component]
    fn RoutedFixture(props: RoutedFixtureProps) -> Element {
        rsx! {
            HistoryProvider {
                history: move |_| Rc::new(MemoryHistory::with_initial_path(props.path.clone())) as Rc<dyn History>,
                Router::<Route> {}
            }
        }
    }

    fn routed_dom(path: &str) -> VirtualDom {
        let mut dom = VirtualDom::new_with_props(
            RoutedFixture,
            RoutedFixtureProps { path: path.to_owned() },
        );
        dom.rebuild_in_place();
        dom
    }

    fn rendered_strings(dom: &VirtualDom) -> Vec<String> {
        let root = dom.base_scope().root_node();
        let mut nodes = root
            .template
            .roots
            .iter()
            .map(|node| (root, node))
            .collect::<Vec<_>>();
        let mut strings = Vec::new();
        while let Some((vnode, node)) = nodes.pop() {
            match node {
                TemplateNode::Text { text } => strings.push((*text).to_owned()),
                TemplateNode::Element { children, .. } => {
                    nodes.extend(children.iter().map(|child| (vnode, child)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(text) => strings.push(text.value.clone()),
                    DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().flat_map(|child| {
                            child.template.roots.iter().map(move |node| (child, node))
                        }));
                    }
                    DynamicNode::Component(component) => {
                        if let Some(child) = component.mounted_scope(*id, vnode, dom) {
                            let child = child.root_node();
                            nodes.extend(child.template.roots.iter().map(|node| (child, node)));
                        }
                    }
                },
            }
        }
        strings
    }

    fn assert_rendered(dom: &VirtualDom, expected: &str) {
        let strings = rendered_strings(dom);
        assert!(
            strings.iter().any(|text| text.contains(expected)),
            "missing {expected:?} in {strings:?}"
        );
    }

    fn route(path: &str) -> Route {
        Route::from_str(path).unwrap_or_else(|error| panic!("{path} should parse: {error}"))
    }

    #[test]
    fn shipped_client_addresses_reach_their_pages_not_the_not_found_page() {
        assert!(matches!(
            route("/factories/f1/cards/abc"),
            Route::Card { work_item_id, .. } if work_item_id == "abc"
        ));
        assert!(matches!(
            route("/factories/f1/cards/abc/new/def"),
            Route::CardNewSession { work_item_id, draft_session_id, .. } if work_item_id == "abc" && draft_session_id == "def"
        ));
        assert!(matches!(
            route("/factories/f1/settings"),
            Route::SettingsIndex { .. }
        ));
        assert!(matches!(
            route("/factories/f1/settings/board?new=1"),
            Route::SettingsBoard { new: Some(_), .. }
        ));
        assert!(matches!(
            route("/factories/f1/settings/board?board=ops"),
            Route::SettingsBoard { board: Some(board), .. } if board == "ops"
        ));
        for page in ["models", "preferences"] {
            assert!(matches!(
                route(&format!("/factories/f1/settings/{page}")),
                Route::Settings { section, .. } if section == page
            ));
        }
        assert!(matches!(
            route("/settings/models"),
            Route::GlobalSettings { section } if section == "models"
        ));
        assert!(matches!(
            route("/settings/connections"),
            Route::FirstFactoryConnections {}
        ));
        assert!(matches!(
            route("/factories/f1/work/config"),
            Route::WorkConfig { .. }
        ));
        assert!(matches!(
            route("/factories/f1/work/config/build"),
            Route::WorkConfigPhase { phase_key, .. } if phase_key == "build"
        ));
        assert!(matches!(
            route("/factories/f1/boards/ops/config/review"),
            Route::BoardConfigPhase { board_id, phase_key, .. } if board_id == "ops" && phase_key == "review"
        ));
        assert!(matches!(
            route("/threads/abc"),
            Route::ChannelThread { thread_id, sessionId: None } if thread_id == "abc"
        ));
        assert!(matches!(
            route("/threads/abc?sessionId=session-1"),
            Route::ChannelThread { thread_id, sessionId } if thread_id == "abc" && sessionId.as_deref() == Some("session-1")
        ));
        assert!(matches!(
            route("/factories/f1/workspaces/ws/threads/thread?sessionId=session-1"),
            Route::WorkspaceSession { sessionId, .. } if sessionId.as_deref() == Some("session-1")
        ));
        assert_eq!(route("/stored-agents"), Route::StoredAgents {});
        for page in ["activity", "metrics", "audit"] {
            assert!(
                !matches!(
                    route(&format!("/factories/f1/{page}")),
                    Route::NotFound { .. }
                ),
                "{page}"
            );
        }
        assert!(matches!(
            route("/factories/f1/fleet"),
            Route::Fleet { project_id } if project_id == "f1"
        ));
        assert!(matches!(
            route("/factories/f1/boards/ops/moves?into=build"),
            Route::BoardMoves { board_id, into: Some(into), .. } if board_id == "ops" && into == "build"
        ));
        assert_eq!(
            super::config_route("f1".into(), "work", Some("build".into())),
            route("/factories/f1/work/config/build")
        );
        assert_eq!(
            super::config_route("f1".into(), "ops", None),
            route("/factories/f1/boards/ops/config")
        );
        assert!(matches!(route("/nowhere/at/all"), Route::NotFound { .. }));
    }

    #[derive(Clone, Debug, PartialEq, Routable)]
    enum HomeFixtureRoute {
        #[route("/")]
        HomeFixture {},
        #[route("/new-board")]
        NewBoardFixture {},
    }

    #[component]
    fn HomeFixture() -> Element {
        super::factory_home_empty("f1".to_owned())
    }

    #[component]
    fn NewBoardFixture() -> Element {
        rsx! { "New board" }
    }

    #[test]
    fn factory_root_keeps_the_board_home_contract() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                HistoryProvider {
                    history: move |_| Rc::new(MemoryHistory::default()) as Rc<dyn History>,
                    Router::<HomeFixtureRoute> {}
                }
            }
        });
        dom.rebuild_in_place();
        let strings = rendered_strings(&dom);
        assert!(strings.iter().any(|text| text == "No boards installed."), "{strings:?}");
        assert!(strings.iter().any(|text| text == "Create a board"), "{strings:?}");
        assert!(!strings.iter().any(|text| text.contains("not mounted")), "{strings:?}");
    }

    #[test]
    fn s3_deep_links_are_labelled_not_mounted_with_their_scope() {
        for (path, title) in [
            ("/factories/f1/home", "Home is not mounted (f1)"),
            ("/factories/f1/start", "Start is not mounted (f1)"),
            ("/factories/f1/start/prototype", "Prototype Start is not mounted (f1)"),
            ("/factories/f1/start?workflow_id=build", "Start is not mounted (f1 / build)"),
            ("/factories/f1/chats/new", "New chat is not mounted (f1)"),
            ("/factories/f1/chats/chat%201", "Chat is not mounted (f1 / chat 1)"),
            ("/factories/f1/ask-fabro", "Ask Fabro is not mounted (f1)"),
            ("/factories/f1/ask-fabro?run_id=run%201", "Ask Fabro is not mounted (f1 / run 1)"),
            ("/factories/f1/runs/run%201", "Run is not mounted (f1 / run 1)"),
            ("/factories/f1/runs/run%201/ask", "Run chat is not mounted (f1 / run 1)"),
        ] {
            let dom = routed_dom(path);
            assert_rendered(&dom, title);
            assert_rendered(&dom, "Open the mounted run UI");
            let strings = rendered_strings(&dom);
            assert!(!strings.iter().any(|text| text.contains("Loading")), "{path}: {strings:?}");
            assert!(!strings.iter().any(|text| text.contains("Page not found")), "{path}: {strings:?}");
        }
        assert!(matches!(route("/start"), Route::NotFound { .. }));
        assert!(matches!(route("/chats/new"), Route::NotFound { .. }));
    }

    #[test]
    fn navigation_between_s3_links_updates_the_current_props() {
        let mut dom = routed_dom("/factories/f1/start?workflow_id=first");
        assert_rendered(&dom, "Start is not mounted (f1 / first)");
        dom.render_immediate(&mut NoOpMutations);
        let strings = rendered_strings(&dom);
        assert!(strings.iter().any(|text| text == "Start is not mounted (f1 / second)"), "{strings:?}");
        assert!(!strings.iter().any(|text| text == "Start is not mounted (f1 / first)"), "{strings:?}");
    }

    #[test]
    fn signin_and_workspace_new_session_routes_parse() {
        assert!(matches!(route("/signin"), Route::Signin { returnTo: None }));
        assert!(matches!(
            route("/signin?returnTo=/factories/f1"),
            Route::Signin { returnTo: Some(return_to) } if return_to == "/factories/f1"
        ));
        assert!(matches!(
            route("/factories/f1/workspaces/ws1/new/draft1"),
            Route::WorkspaceNewSession { project_id, workspace_id, draft_session_id }
                if project_id == "f1" && workspace_id == "ws1" && draft_session_id == "draft1"
        ));
    }

    #[test]
    fn return_to_route_only_accepts_safe_internal_paths() {
        use super::return_to_route;
        assert!(matches!(
            return_to_route(Some("/factories/f1")),
            Some(Route::FactoryHome { .. })
        ));
        assert_eq!(return_to_route(Some("/")), Some(Route::Home {}));
        assert_eq!(return_to_route(None), None);
        assert_eq!(return_to_route(Some("")), None);
        assert_eq!(return_to_route(Some("https://evil.example")), None);
        assert_eq!(return_to_route(Some("//evil.example")), None);
        assert_eq!(return_to_route(Some("/\\evil.example")), None);
        assert_eq!(return_to_route(Some("/nowhere/at/all")), None);
    }
}
