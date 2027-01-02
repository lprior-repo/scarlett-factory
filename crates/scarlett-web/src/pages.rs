use dioxus::prelude::*;

use crate::{
    api, attention, audit,
    board::BoardScreen,
    board_settings, card_page, create_board, datasets,
    features::{self, Availability, Feature},
    fleet, intake, knowledge, overview, parity,
    routes::{Route, config_route, return_to_route, skills_route},
    rule_decisions, schedules, sessions, settings,
    shell::{ErrorNotice, FactoryShell, Redirect},
    stored_agents, ui,
};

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
        Some(Ok(settings::AccountState::AuthDisabled(_))) => rsx! {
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
    let child = rsx! {
        main { class: "center",
            ui::EmptyState {
                title: "No boards installed.".to_string(),
                description: None,
                child: Some(rsx! { Link { to: Route::CreateBoard { project_id: project_id.clone() }, "Create a board" } }),
            }
        }
    };
    rsx! { FactoryShell { project_id, active: String::new(), child } }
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

#[component]
pub(crate) fn Datasets(project_id: String, dataset_id: Option<String>) -> Element {
    let child = rsx! { datasets::DatasetsPage { project_id: project_id.clone(), dataset_id } };
    rsx! { FactoryShell { project_id, active: "work".to_string(), child } }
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

async fn s19_access() -> Result<parity::s19::AccessContext, String> {
    match settings::load_account()
        .await
        .map_err(|error| error.to_string())?
    {
        settings::AccountState::AuthDisabled(session) => {
            let access = session.builder_access;
            Ok(parity::s19::AccessContext {
                authenticated: true,
                auth_enabled: false,
                user_id: session.user.and_then(|user| user.user_id),
                can_write_agents: access.can_write_agents,
                can_write_skills: access.can_write_skills,
                can_use_favorites: access.can_use_favorites,
                can_read_infrastructure: access.can_read_infrastructure,
            })
        }
        settings::AccountState::SignedOut => Ok(parity::s19::AccessContext::default()),
        settings::AccountState::SignedIn(session) => {
            let user_id = session
                .user
                .and_then(|user| user.user_id)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| "The signed-in account is missing its user ID.".to_owned())?;
            let access = session.builder_access;
            Ok(parity::s19::AccessContext {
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

fn select_project<'a>(
    projects: &'a [api::Project],
    requested: Option<&str>,
) -> Option<&'a api::Project> {
    match requested {
        Some(id) => projects.iter().find(|project| project.id == id),
        None => projects.first(),
    }
}

fn s19_screen(
    kind: parity::s19::ScreenKind,
    id: Option<String>,
    template_slug: Option<String>,
) -> Element {
    let projects = use_resource(api::projects);
    let access = use_resource(s19_access);
    let route = try_consume_context::<dioxus::router::RouterContext>()
        .map(|router| router.full_route_string())
        .unwrap_or_default();
    let query = route
        .split_once('?')
        .map(|(_, rest)| rest.split('#').next().unwrap_or(rest))
        .map(parity::s19::parse_query)
        .unwrap_or_default();
    match (&*projects.read(), &*access.read()) {
        (Some(Ok(projects)), Some(Ok(access))) => {
            let requested = query
                .get("project")
                .and_then(|values| values.first())
                .map(String::as_str);
            let Some(project) = select_project(projects, requested) else {
                return rsx! { Redirect { to: Route::Onboarding {} } };
            };
            let registration = parity::s19::registration(parity::s19::BuilderClient::new(
                std::sync::Arc::new(parity::s19::HttpTransport),
                project.id.clone(),
            ));
            parity::s19::render(
                &registration,
                kind,
                parity::s19::ScreenContext {
                    id,
                    template_slug,
                    query,
                    access: access.clone(),
                },
            )
        }
        (Some(Err(error)), _) => rsx! { ErrorNotice { message: error.to_string() } },
        (_, Some(Err(error))) => rsx! { ErrorNotice { message: error.clone() } },
        _ => rsx! { p { role: "status", "Loading…" } },
    }
}

#[component]
pub(crate) fn S19BuilderRoot() -> Element {
    s19_screen(parity::s19::ScreenKind::BuilderRoot, None, None)
}

#[component]
pub(crate) fn S19Agents() -> Element {
    s19_screen(parity::s19::ScreenKind::Agents, None, None)
}

#[component]
pub(crate) fn S19CreateAgent() -> Element {
    s19_screen(parity::s19::ScreenKind::CreateAgent, None, None)
}

#[component]
pub(crate) fn S19EditAgent(id: String) -> Element {
    s19_screen(parity::s19::ScreenKind::EditAgent, Some(id), None)
}

#[component]
pub(crate) fn S19ViewAgent(id: String) -> Element {
    s19_screen(parity::s19::ScreenKind::ViewAgent, Some(id), None)
}

#[component]
pub(crate) fn S19Skills() -> Element {
    s19_screen(parity::s19::ScreenKind::Skills, None, None)
}

#[component]
pub(crate) fn S19CreateSkill() -> Element {
    s19_screen(parity::s19::ScreenKind::CreateSkill, None, None)
}

#[component]
pub(crate) fn S19EditSkill(id: String) -> Element {
    s19_screen(parity::s19::ScreenKind::EditSkill, Some(id), None)
}

#[component]
pub(crate) fn S19ViewSkill(id: String) -> Element {
    s19_screen(parity::s19::ScreenKind::ViewSkill, Some(id), None)
}

#[component]
pub(crate) fn S19Favorites() -> Element {
    s19_screen(parity::s19::ScreenKind::Favorites, None, None)
}

#[component]
pub(crate) fn S19Library() -> Element {
    s19_screen(parity::s19::ScreenKind::Library, None, None)
}

#[component]
pub(crate) fn S19Infrastructure() -> Element {
    s19_screen(parity::s19::ScreenKind::Infrastructure, None, None)
}

#[component]
pub(crate) fn S19Templates() -> Element {
    s19_screen(parity::s19::ScreenKind::Templates, None, None)
}

#[component]
pub(crate) fn S19Template(#[allow(non_snake_case)] templateSlug: String) -> Element {
    s19_screen(parity::s19::ScreenKind::Template, None, Some(templateSlug))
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
    fn requested_project_wins_and_unknown_falls_back_to_none() {
        let projects = vec![factory("alpha"), factory("beta")];
        let picked = select_project(&projects, Some("beta"));
        assert_eq!(picked.map(|project| project.id.as_str()), Some("beta"));
        let first = select_project(&projects, None);
        assert_eq!(first.map(|project| project.id.as_str()), Some("alpha"));
        assert!(select_project(&projects, Some("gamma")).is_none());
        assert!(select_project(&[], None).is_none());
    }
}
