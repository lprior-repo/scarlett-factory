mod api;
mod attention;
mod board;
mod board_run_queue;
mod board_settings;
mod card_metadata;
mod card_page;
mod card_timeline;
mod command_palette;
mod create_board;
mod dates;
mod factory_switcher;
mod feed;
mod intake;
mod intake_history;
mod intake_test;
mod intake_test_result;
mod knowledge;
mod models;
mod new_session;
mod overview;
mod rule_decisions;
mod sessions;
mod settings;

use dioxus::prelude::*;

use api::{BoardCatalog, Project};
use board::BoardScreen;
use new_session::{CardNewSession, NewSession, UserNewSession};

#[derive(Clone, Debug, PartialEq, Routable)]
enum Route {
    #[layout(AppShell)]
    #[route("/")]
    Home {},
    #[route("/onboarding")]
    Onboarding {},
    #[route("/factories/:project_id")]
    FactoryHome { project_id: String },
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
    #[route("/factories/:project_id/rules?:group")]
    RuleDecisions {
        project_id: String,
        group: Option<String>,
    },
    #[route("/factories/:project_id/activity")]
    Activity { project_id: String },
    #[route("/factories/:project_id/metrics")]
    Metrics { project_id: String },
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
    #[route("/factories/:project_id/settings/connections/slack")]
    SettingsSlack { project_id: String },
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
    // Legacy settings alias routes: the shipped bundle redirects these to canonical
    // settings sections. The aliases remain for backward compatibility with bookmarks
    // and links, matching the original Mastra Factory client.
    #[route("/factories/:project_id/settings/preferences")]
    SettingsPreferences { project_id: String },
    #[route("/factories/:project_id/settings/personal-models")]
    SettingsPersonalModels { project_id: String },
    #[route("/factories/:project_id/settings/factory-memory")]
    SettingsFactoryMemory { project_id: String },
    #[route("/factories/:project_id/settings/environment")]
    SettingsEnvironment { project_id: String },
    #[route("/factories/:project_id/settings/:section")]
    Settings { project_id: String, section: String },
    #[route("/factories/:project_id/workspaces/:workspace_id/threads/:thread_id")]
    WorkspaceSession {
        project_id: String,
        workspace_id: String,
        thread_id: String,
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
    #[route("/threads/:thread_id")]
    ChannelThread { thread_id: String },
    // Draft session creation (UNPROVEN against the native server; see new_session.rs)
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
    // Review routes to the review board when it exists, else Work
    #[route("/factories/:project_id/review")]
    Review { project_id: String },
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
    rsx! {
        document::Stylesheet { href: asset!("/assets/factory.css") }
        Router::<Route> {}
    }
}

#[component]
fn AppShell() -> Element {
    let is_open = use_signal(|| false);

    use_effect(move || {
        command_palette::register_shortcuts(is_open);
    });

    rsx! {
        Outlet::<Route> {}
        command_palette::CommandPalette { is_open }
    }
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
    let _ = section;
    rsx! { Redirect { to: Route::Home {} } }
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
    let mut state = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let navigator = use_navigator();
    rsx! {
        main { class: "center", "data-testid": "onboarding",
            h1 { "Create a factory" }
            form {
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    async move {
                        if busy() { return; }
                        let Some(name) = form_text(&event, "name").filter(|name| !name.trim().is_empty()) else { return; };
                        busy.set(true);
                        let result = api::create_project(name.trim()).await;
                        state.set(result.as_ref().err().map(ToString::to_string));
                        busy.set(false);
                        if let Ok(project) = result
                            && let Some(external) = navigator.replace(Route::FactoryHome { project_id: project.id })
                        {
                            tracing::warn!(?external, "Expected local route");
                        }
                    }
                },
                label { r#for: "factory-name", "Factory name" }
                input { id: "factory-name", name: "name", required: true, maxlength: 120 }
                button { r#type: "submit", disabled: busy(), "Create factory" }
            }
            if let Some(message) = state() {
                ErrorNotice { message }
            }
        }
    }
}

#[component]
fn FactoryHome(project_id: String) -> Element {
    let child = rsx! { FactoryIndex { project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: String::new(), child } }
}

#[component]
fn FactoryIndex(project_id: String) -> Element {
    let shell = use_context::<FactoryShellData>();
    match &*shell.read() {
        Some(Ok((_, catalog))) => match catalog.boards.first() {
            Some(board) => rsx! { Redirect { to: board_route(&project_id, &board.id, None) } },
            None => rsx! { main { class: "center", h1 { "No boards installed." } } },
        },
        _ => rsx! {},
    }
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
        // The sidebar and board queue use the same catalog response.
        futures::try_join!(api::project(&project_id), api::catalog(project_id.clone()))
    }));
    use_context_provider(|| shell);
    match &*shell.read() {
        Some(Ok(_)) => rsx! {
            div { class: "app-frame",
                Sidebar { active }
                {child}
            }
        },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading factory…" } },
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
    let child =
        rsx! { overview::OverviewScreen { key: "{project_id}", project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn Attention(project_id: String) -> Element {
    let child = rsx! { attention::AttentionPage { project_id: project_id.clone() } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn Knowledge(project_id: String) -> Element {
    let features = use_context::<Resource<Result<api::Features, api::ApiError>>>();
    let child = match &*features.read() {
        Some(Ok(features)) if features.knowledge => {
            rsx! { knowledge::KnowledgePage { key: "{project_id}", project_id: project_id.clone() } }
        }
        Some(Ok(_)) => {
            rsx! { main { class: "knowledge", h1 { "Knowledge" } p { "Knowledge is not enabled for this deployment." } } }
        }
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading Factory features…" } },
    };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn RuleDecisions(project_id: String, group: Option<String>) -> Element {
    let child =
        rsx! { rule_decisions::RuleDecisionsPage { project_id: project_id.clone(), group } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

/// The shipped client lands these pages on the factory home.
#[component]
fn Activity(project_id: String) -> Element {
    rsx! { FactoryHome { project_id } }
}

#[component]
fn Metrics(project_id: String) -> Element {
    rsx! { FactoryHome { project_id } }
}

#[component]
fn Audit(project_id: String) -> Element {
    rsx! { FactoryHome { project_id } }
}

/// Legacy `rules` and `moves` pages open the board's configuration, at `?into=` when given.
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

/// Board-scoped skill addresses open the factory's skills settings.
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
fn SettingsSlack(project_id: String) -> Element {
    rsx! { settings::SlackSettingsPage { project_id } }
}

#[component]
fn SettingsIndex(project_id: String) -> Element {
    rsx! { Redirect { to: Route::Settings { project_id, section: "account".into() } } }
}

/// Legacy aliases that match the shipped bundle's settings route table.
#[component]
fn SettingsPreferences(project_id: String) -> Element {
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

/// `settings/board` sends `?new` to the board creator and anything else to the named board (default `work`).
#[component]
fn SettingsBoard(project_id: String, new: Option<String>, board: Option<String>) -> Element {
    let to = if new.is_some() {
        Route::CreateBoard { project_id }
    } else {
        board_route(&project_id, board.as_deref().unwrap_or("work"), None)
    };
    rsx! { Redirect { to } }
}

/// A bare `/settings/connections` opens the first factory's connections.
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

/// A bare `/threads/:id` link opens the thread in the first factory's channel workspace.
#[component]
fn ChannelThread(thread_id: String) -> Element {
    let projects = use_resource(api::projects);
    match &*projects.read() {
        Some(Ok(list)) => match list.first() {
            Some(project) => rsx! { Redirect { to: Route::WorkspaceSession {
                project_id: project.id.clone(),
                workspace_id: "channel".into(),
                thread_id,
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
fn WorkspaceSession(project_id: String, workspace_id: String, thread_id: String) -> Element {
    let child = rsx! { sessions::SessionPage { project_id: project_id.clone(), workspace_id: Some(workspace_id), thread_id } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn UserSession(project_id: String, thread_id: String) -> Element {
    let child = rsx! { sessions::SessionPage { project_id: project_id.clone(), thread_id } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
}

#[component]
fn Card(project_id: String, work_item_id: String) -> Element {
    let child = rsx! { card_page::CardPage { project_id: project_id.clone(), work_item_id: work_item_id.clone() } };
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
    let features = use_context::<Resource<Result<api::Features, api::ApiError>>>();
    let shell = use_context::<FactoryShellData>();
    let shell = shell.read();
    let Some(Ok((project, catalog))) = &*shell else {
        return rsx! {};
    };
    let knowledge_enabled = matches!(&*features.read(), Some(Ok(features)) if features.knowledge);
    rsx! {
        aside { class: "sidebar",
            Link { to: Route::Home {}, class: "brand", "Scarlett" }
            h2 { "{project.name}" }
            factory_switcher::FactorySwitcher { project_id: project.id.clone(), project_name: project.name.clone() }
            nav { aria_label: "Boards",
                for board in &catalog.boards {
                    Link {
                        key: "{board.id}",
                        to: board_route(&project.id, &board.id, None),
                        class: "board-link",
                        aria_current: if board.id == active { "page" } else { "false" },
                        "{board.name.as_deref().unwrap_or(&board.title)}"
                    }
                }
                Link { to: Route::CreateBoard { project_id: project.id.clone() }, "New board" }
            }
            nav { aria_label: "Factory",
                Link { to: Route::Overview { project_id: project.id.clone() }, "Overview" }
                if !active.is_empty() {
                    Link { to: intake_route(&project.id, &active), "Routing" }
                    Link { to: Route::BoardSettings { project_id: project.id.clone(), board_id: active.clone(), phase_key: None }, "Board settings" }
                }
                Link { to: Route::Attention { project_id: project.id.clone() }, "Attention" }
                if knowledge_enabled {
                    Link { to: Route::Knowledge { project_id: project.id.clone() }, "Knowledge" }
                }
                Link { to: Route::Settings { project_id: project.id.clone(), section: "preferences".into() }, "Settings" }
            }
            sessions::SessionSidebar { project_id: project.id.clone() }
        }
    }
}

#[component]
fn ErrorNotice(message: String) -> Element {
    rsx! { p { class: "error", role: "alert", "{message}" } }
}

fn form_text(event: &FormEvent, name: &str) -> Option<String> {
    match event.get_first(name)? {
        FormValue::Text(value) => Some(value),
        FormValue::File(_) => None,
    }
}

#[component]
fn NotFound(segments: Vec<String>) -> Element {
    // Unknown addresses open Scarlett home, as the shipped client does.
    let _ = segments;
    rsx! { Redirect { to: Route::Home {} } }
}

/// Review opens the `review` board when the factory has one, else Work (as the original does).
/// The original's `?search` query on the Work fallback is not carried over yet.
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
mod tests {
    use std::str::FromStr;

    use super::Route;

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
        assert!(matches!(
            route("/factories/f1/settings/models"),
            Route::Settings { section, .. } if section == "models"
        ));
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
            Route::ChannelThread { thread_id } if thread_id == "abc"
        ));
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
}
